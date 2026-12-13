use super::*;
use std::sync::atomic::AtomicU64;

const DURATION: f64 = 4.004;
const TARGET: f64 = 5.0;
const TICKS: i64 = 360360;
const PRIMARY: &str = "https://hs.embedse.com/a/list.m3u8";
const SECONDARY: &str = "https://hs.embedse.com/b/list.m3u8";

fn packet(pts: i64) -> Vec<u8> {
    let mut packet = vec![
        0x47, 0x41, 0, 0x10, 0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5, 0x21, 0, 1, 0, 1,
    ];
    packet.resize(188, 0);
    assert!(timing::translate(&mut packet, pts));
    packet
}

struct Feeds {
    edge: AtomicU64,
    backup: AtomicU64,
    resets: AtomicBool,
    fail: AtomicBool,
    backup_clips: AtomicU64,
    backup_pages: AtomicU64,
}
impl Loader for Feeds {
    fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
        let primary = url.contains("/a/");
        if primary && self.fail.load(Ordering::Relaxed) {
            bail!("primary failed")
        }
        if url.ends_with(".m3u8") {
            let (edge, count) = if primary {
                (self.edge.load(Ordering::Relaxed), 17)
            } else {
                self.backup_pages.fetch_add(1, Ordering::Relaxed);
                (self.backup.load(Ordering::Relaxed), 15)
            };
            let start = edge - count + 1;
            let mut body =
                format!("#EXTM3U\n#EXT-X-TARGETDURATION:{TARGET}\n#EXT-X-MEDIA-SEQUENCE:{start}\n");
            for n in start..=edge {
                body += &format!("#EXTINF:{DURATION},\n{n}.ts\n");
            }
            return Ok(body.into_bytes());
        }
        if !primary {
            self.backup_clips.fetch_add(1, Ordering::Relaxed);
        }
        let n: i64 = url
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".ts")
            .parse()?;
        let position = if self.resets.load(Ordering::Relaxed) && n >= 101 {
            n - 101
        } else {
            n
        };
        Ok(packet(position * TICKS))
    }
}

fn playing() -> (Arc<Feeds>, Arc<Engine>) {
    let feeds = Arc::new(Feeds {
        edge: 100.into(),
        backup: 100.into(),
        resets: false.into(),
        fail: false.into(),
        backup_clips: 0.into(),
        backup_pages: 0.into(),
    });
    let sources = [PRIMARY, SECONDARY].map(|url| Broadcast {
        name: url.into(),
        url: url.into(),
        backups: Vec::new(),
    });
    let engine = Engine::new(sources.to_vec(), feeds.clone());
    let first = engine.playlist().unwrap();
    assert!(engine.active());
    assert_eq!(engine.status()["activeSource"], 1);
    engine.state.lock().unwrap().probing = true; // deterministic, simulate probes explicitly
    let names: Vec<_> = first.lines().filter(|l| l.ends_with(".ts")).collect();
    for name in &names[names.len() - 3..] {
        engine.segment(name).unwrap();
    }
    let full = engine.playlist().unwrap();
    let last = engine.segment(full.lines().last().unwrap()).unwrap();
    assert_eq!(timing::first_video(&last), Some(100 * TICKS));
    (feeds, engine)
}
fn late(engine: &Engine, remaining: f64) {
    let mut s = engine.state.lock().unwrap();
    s.peers[0].advanced = Some(Instant::now() - interval(TARGET * 1.5));
    s.play_until = Some(Instant::now() + interval(remaining));
}
#[test]
fn ufc_unchanged_window_while_buffered_does_not_force_a_replay() {
    // Reproduction with the observed 5s target and four 4.004s deliveries.
    let (feeds, e) = playing();
    late(&e, 4.0 * DURATION - 1.5 * TARGET);
    let same = e.playlist().unwrap();
    assert_eq!(e.status()["deferredSwitches"], 1);
    assert_eq!(e.status()["emergencySwitches"], 0);
    assert_eq!(feeds.backup_clips.load(Ordering::Relaxed), 0);
    feeds.edge.store(101, Ordering::Relaxed);
    let next = e.playlist().unwrap();
    assert_ne!(same, next);
    let media = e.segment(next.lines().last().unwrap()).unwrap();
    assert_eq!(timing::first_video(&media), Some(101 * TICKS));
    assert_eq!(e.status()["activeSource"], 1);
}
#[test]
fn depleted_buffer_switches_and_does_not_recycle_the_previous_window() {
    let (feeds, e) = playing();
    late(&e, 0.0);
    let body = e.playlist().unwrap();
    assert!(body.contains("#EXT-X-DISCONTINUITY\n"));
    assert_eq!(e.status()["emergencySwitches"], 1);
    let name = body.lines().find(|l| l.ends_with(".ts")).unwrap();
    let first = e.segment(name).unwrap();
    assert_eq!(timing::first_video(&first), Some(101 * TICKS));
    assert_eq!(first, e.segment(name).unwrap());
    assert!((1..=2).contains(&feeds.backup_clips.load(Ordering::Relaxed))); // first plus optional lookahead
    let view = e.state.lock().unwrap().view.clone().unwrap();
    assert!(e.handoff(1, &view).is_err());
    assert_eq!(e.status()["skippedRepeatWindows"], 1);
}
#[test]
fn recent_verified_successor_can_rescue_a_failed_playlist_without_another_lookup() {
    let (feeds, e) = playing();
    feeds.backup.store(101, Ordering::Relaxed);
    let fresh = Loaded::load(feeds.as_ref(), SECONDARY, 1).unwrap();
    {
        let mut s = e.state.lock().unwrap();
        let item = s.view.as_ref().unwrap().edge().clone();
        let other = s.peers[1].raw.as_ref().unwrap().edge().clone();
        let p = packet(100 * TICKS);
        s.peers[1].evidence = Some(alignment::identify(&item, &p, &other, &p));
        s.peers[1].update(fresh, Instant::now());
    }
    let reads = feeds.backup_pages.load(Ordering::Relaxed);
    feeds.fail.store(true, Ordering::Relaxed);
    let page = e.playlist().unwrap();
    assert!(!page.contains("#EXT-X-DISCONTINUITY\n"));
    assert_eq!(feeds.backup_pages.load(Ordering::Relaxed), reads);
    assert_eq!(e.status()["seamlessSwitches"], 1);
}
#[test]
fn a_transient_reload_error_preserves_buffered_video() {
    let (feeds, e) = playing();
    feeds.fail.store(true, Ordering::Relaxed);
    let page = e.playlist().unwrap();
    assert_eq!(e.status()["deferredSwitches"], 1);
    assert_eq!(feeds.backup_clips.load(Ordering::Relaxed), 0);
    feeds.fail.store(false, Ordering::Relaxed);
    feeds.edge.store(101, Ordering::Relaxed);
    assert_ne!(e.playlist().unwrap(), page);
    assert_eq!(e.status()["activeSource"], 1);
}
#[test]
fn verified_handoff_requires_the_next_video_time() {
    for reset in [false, true] {
        let (feeds, e) = playing();
        {
            let mut s = e.state.lock().unwrap();
            let main = s.view.as_ref().unwrap().edge().clone();
            let other = s.peers[1].raw.as_ref().unwrap().edge().clone();
            let p = packet(100 * TICKS);
            s.peers[1].evidence = Some(alignment::identify(&main, &p, &other, &p));
        }
        feeds.fail.store(true, Ordering::Relaxed);
        feeds.resets.store(reset, Ordering::Relaxed);
        feeds.backup.store(101, Ordering::Relaxed);
        let body = e.playlist().unwrap();
        assert_eq!(body.contains("#EXT-X-DISCONTINUITY\n"), reset);
        let data = e.segment(body.lines().last().unwrap()).unwrap();
        assert_eq!(timing::first_video(&data), Some(101 * TICKS));
        assert_eq!(e.status()["seamlessSwitches"], u64::from(!reset));
    }
}
#[test]
fn same_source_pts_reset_is_corrected_and_repeat_reads_are_stable() {
    let (feeds, e) = playing();
    feeds.resets.store(true, Ordering::Relaxed);
    for n in [101, 102] {
        feeds.edge.store(n, Ordering::Relaxed);
        let body = e.playlist().unwrap();
        let name = body.lines().last().unwrap();
        let data = e.segment(name).unwrap();
        assert_eq!(timing::first_video(&data), Some(n as i64 * TICKS));
        assert_eq!(data, e.segment(name).unwrap());
    }
    assert_eq!(e.status()["timestampCorrections"], 1);
    assert_eq!(e.status()["emergencySwitches"], 0);
}
#[test]
fn regressions_stay_hidden_and_idle_data_expires() {
    let (feeds, e) = playing();
    feeds.edge.store(99, Ordering::Relaxed);
    e.playlist().unwrap();
    assert_eq!(e.status()["lastSequence"], 100);
    assert_eq!(e.status()["playlistRegressions"], 1);
    e.state.lock().unwrap().last_access = Some(Instant::now() - interval(17.0 * DURATION));
    e.expire();
    assert!(!e.active());
    assert!(e.expires_in().is_none());
}
