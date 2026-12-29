use super::*;
use std::sync::atomic::AtomicU64;

const DURATION: f64 = 4.004;
const TARGET: f64 = 5.0;
const TICKS: i64 = 360360;
const PRIMARY: &str = "https://hs.embedse.com/a/list.m3u8";
const SECONDARY: &str = "https://hs.embedse.com/b/list.m3u8";
const THIRD_FEED: &str = "https://hs.embedse.com/c/list.m3u8";

fn packet(pts: i64) -> Vec<u8> {
    let mut packet = vec![
        0x47, 0x41, 0, 0x10, 0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5, 0x21, 0, 1, 0, 1,
    ];
    packet.resize(188, 0);
    assert!(timing::translate(&mut packet, pts));
    packet
}

type PlaylistHook = Box<dyn FnOnce() -> Result<()> + Send>;

struct Feeds {
    edge: AtomicU64,
    primary_count: AtomicU64,
    backup: AtomicU64,
    reset_at: AtomicU64,
    fail: AtomicBool,
    ended: AtomicBool,
    missing_clip: AtomicBool,
    split_clips: AtomicBool,
    backup_clips: AtomicU64,
    backup_pages: AtomicU64,
    on_primary_playlist: Mutex<Option<PlaylistHook>>,
    on_other_playlist: Mutex<Option<PlaylistHook>>,
    on_backup_clip: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}
impl Loader for Feeds {
    fn resolve(&self, backup: &provider::Backup) -> Option<provider::PlaylistUrl> {
        Some(backup.name.clone().into())
    }

    fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
        if url.contains("/offline/") {
            bail!("unavailable feed")
        }
        let primary = url.contains("/a/");
        if url == PRIMARY {
            let next = self.on_primary_playlist.lock().unwrap().take();
            if let Some(hook) = next {
                hook()?;
            }
        } else if url.ends_with("/c/list.m3u8")
            && let Some(hook) = self.on_other_playlist.lock().unwrap().take()
        {
            hook()?;
        }
        if self.split_clips.load(Ordering::Relaxed)
            && url.ends_with(".ts")
            && !url.ends_with("/b/101.ts")
            && !url.ends_with("/c/102.ts")
            && !url.ends_with("/a/103.ts")
        {
            bail!("clip unavailable on this mirror")
        }
        if primary && self.fail.load(Ordering::Relaxed) {
            bail!("primary failed")
        }
        if url.ends_with(".m3u8") {
            let (edge, count) = if primary {
                (
                    self.edge.load(Ordering::Relaxed),
                    self.primary_count.load(Ordering::Relaxed),
                )
            } else {
                self.backup_pages.fetch_add(1, Ordering::Relaxed);
                let edge = self.backup.load(Ordering::Relaxed);
                (edge - u64::from(url.contains("/lag/")), 15)
            };
            let start = edge - count + 1;
            let mut body =
                format!("#EXTM3U\n#EXT-X-TARGETDURATION:{TARGET}\n#EXT-X-MEDIA-SEQUENCE:{start}\n");
            for n in start..=edge {
                body += &format!("#EXTINF:{DURATION},\n{n}.ts\n");
            }
            if primary && self.ended.load(Ordering::Relaxed) {
                body += "#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-ENDLIST\n";
            }
            return Ok(body.into_bytes());
        }
        if !primary {
            self.backup_clips.fetch_add(1, Ordering::Relaxed);
            if let Some(f) = self.on_backup_clip.lock().unwrap().take() {
                f();
            }
        }
        if (url.ends_with("/a/101.ts") || url.ends_with("/b/102.ts"))
            && self.missing_clip.load(Ordering::Relaxed)
        {
            bail!("segment advertised before it is ready")
        }
        let n: i64 = url
            .split('?')
            .next()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".ts")
            .parse()?;
        let reset = self.reset_at.load(Ordering::Relaxed) as i64;
        let position = if n >= reset { n - reset } else { n };
        Ok(packet(position * TICKS))
    }
}

fn playing() -> (Arc<Feeds>, Arc<Engine>) {
    playing_with(&[PRIMARY, SECONDARY])
}

#[test]
fn player_loader_follows_the_source_through_renditions_and_refreshes() {
    struct Player(Mutex<Vec<bool>>);
    impl provider::PlaylistReader for Player {
        fn read(&self, url: &str, master: bool) -> Result<Vec<u8>> {
            self.0.lock().unwrap().push(master);
            if master {
                assert_eq!(url, PRIMARY);
                Ok(b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nlevel.m3u8\n".to_vec())
            } else {
                assert_eq!(url, "https://hs.embedse.com/a/level.m3u8");
                Ok(b"#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:4,\n1.ts\n".to_vec())
            }
        }
    }
    struct Direct;
    impl Loader for Direct {
        fn read(&self, _: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
            panic!("the URL alone is insufficient for this player")
        }
    }
    let player = Arc::new(Player(Mutex::default()));
    let source = provider::PlaylistUrl {
        reader: Some(player.clone()),
        ..PRIMARY.into()
    };
    #[cfg(feature = "desktop")]
    assert_eq!(serde_json::to_value(&source).unwrap(), PRIMARY);
    let refresh = source.clone();
    Loaded::load(&Direct, &source, 0).unwrap();
    drop(source);
    Loaded::load(&Direct, &refresh, 0).unwrap();
    drop(refresh);
    assert_eq!(Arc::strong_count(&player), 1);
    assert_eq!(*player.0.lock().unwrap(), [true, false, true, false]);
}

fn test_feeds() -> Arc<Feeds> {
    Arc::new(Feeds {
        edge: 100.into(),
        primary_count: 17.into(),
        backup: 100.into(),
        reset_at: 0.into(),
        fail: false.into(),
        ended: false.into(),
        missing_clip: false.into(),
        split_clips: false.into(),
        backup_clips: 0.into(),
        backup_pages: 0.into(),
        on_primary_playlist: Mutex::default(),
        on_other_playlist: Mutex::default(),
        on_backup_clip: Mutex::default(),
    })
}

fn playing_with(urls: &[&str]) -> (Arc<Feeds>, Arc<Engine>) {
    let feeds = test_feeds();
    let sources = urls.iter().map(|&url| Broadcast {
        name: url.into(),
        url: url.into(),
        backups: Vec::new(),
    });
    let engine = Engine::new(sources.collect(), feeds.clone());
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
#[test]
fn late_segment_cannot_rewind_or_interrupt_newer_playback() {
    let (feeds, engine) = playing();
    feeds.edge.store(102, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
    let newest = names.next().unwrap();
    let older = names.next().unwrap();
    engine.segment(newest).unwrap();
    engine.segment(older).unwrap();
    engine.segment(newest).unwrap();
    {
        let s = engine.state.lock().unwrap();
        assert_eq!(s.last, newest);
        assert_eq!(s.next_pts, Some(103 * TICKS));
    }
    engine.buffer.retain(&[]);
    feeds.missing_clip.store(true, Ordering::Relaxed);
    assert!(engine.segment(older).is_err());
    assert!(!engine.state.lock().unwrap().pending);
}

// After expiry the mirror can reuse the same address for another broadcast.
fn assert_rescue_expires(feeds: &Feeds, engine: &Arc<Engine>, name: &str) {
    feeds.edge.store(
        102 + feeds.primary_count.load(Ordering::Relaxed),
        Ordering::Relaxed,
    );
    engine.playlist().unwrap();
    {
        let mut s = engine.state.lock().unwrap();
        s.retired.get_mut(name).unwrap().1 = Instant::now();
        s.prune(&engine.buffer);
    }
    feeds.reset_at.store(101, Ordering::Relaxed);
    let url = SECONDARY.replace("list.m3u8", "101.ts");
    let fresh = engine
        .buffer
        .fetch_clip(name, &url, SOCKET_TIMEOUT)
        .unwrap();
    assert_eq!(timing::first_video(&fresh.bytes), Some(0));
}

#[test]
fn a_late_request_cannot_move_playback_to_a_mirror() {
    for (in_flight, other_feed) in [(false, false), (true, false), (false, true)] {
        let (feeds, engine) = playing_with_mirror_and_peer(other_feed);
        feeds.edge.store(102, Ordering::Relaxed);
        feeds.backup.store(102, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
        let newest = names.next().unwrap().to_owned();
        let older = names.next().unwrap();
        engine.buffer.retain(&[]);
        feeds.missing_clip.store(true, Ordering::Relaxed);
        if in_flight {
            let reader = engine.clone();
            let latest = newest.clone();
            *feeds.on_backup_clip.lock().unwrap() = Some(Box::new(move || {
                reader.segment(&latest).unwrap();
            }));
        } else {
            engine.segment(&newest).unwrap();
        }
        let clip = engine.segment(older).unwrap();
        assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
        let s = engine.state.lock().unwrap();
        assert_eq!(s.last, newest);
        assert!(!s.pending);
        assert_eq!(s.peers[0].url, PRIMARY);
        assert_eq!(s.peers[0].backups.len(), 1);
        drop(s);
        assert_eq!(
            timing::first_video(&engine.segment(&newest).unwrap()),
            Some(102 * TICKS)
        );
        assert_rescue_expires(&feeds, &engine, older);
    }
}

#[test]
fn a_late_clip_needs_only_one_working_mirror() {
    for head in [true, false] {
        let (feeds, engine) = playing_with_mirror();
        engine.state.lock().unwrap().peers[0].backups =
            broadcast(PRIMARY, &[SECONDARY, "https://hs.embedse.com/c/list.m3u8"])
                .backups
                .into();
        feeds.edge.store(102, Ordering::Relaxed);
        feeds.backup.store(101, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
        let newest = names.next().unwrap();
        let older = names.next().unwrap();
        if !head {
            engine.segment(newest).unwrap();
        }
        engine.buffer.retain(&[]);
        feeds.missing_clip.store(true, Ordering::Relaxed);
        let clip = engine.read_segment(older, !head).unwrap();
        assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
        assert_eq!(feeds.backup_pages.load(Ordering::Relaxed), 1);
        assert_eq!(engine.state.lock().unwrap().peers[0].url, PRIMARY);
    }
}

#[test]
fn newer_delivery_supersedes_an_earlier_failure() {
    let (feeds, engine) = playing();
    feeds.edge.store(102, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
    let newest = names.next().unwrap();
    let older = names.next().unwrap();
    engine.buffer.retain(&[]);
    feeds.missing_clip.store(true, Ordering::Relaxed);
    assert!(engine.segment(older).is_err());
    engine.segment(newest).unwrap();
    feeds.backup.store(103, Ordering::Relaxed);
    feeds.edge.store(103, Ordering::Relaxed);
    engine.playlist().unwrap();
    assert_eq!(engine.status()["activeSource"], 1);
    assert!(!engine.state.lock().unwrap().pending);
}

#[test]
fn out_of_order_read_across_a_clock_reset_preserves_both_timestamps() {
    for reset in [101, 102] {
        let (feeds, engine) = playing_with(&[PRIMARY]);
        feeds.reset_at.store(reset, Ordering::Relaxed);
        feeds.edge.store(102, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        assert_reverse_timestamps(&engine, &page, 102);
    }
}

#[test]
fn a_late_clip_between_two_breaks_uses_its_own_clock() {
    struct Breaks;
    impl Loader for Breaks {
        fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
            if url == PRIMARY {
                return Ok(b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\na.ts\n\
                    #EXT-X-DISCONTINUITY\n#EXTINF:4,\nb.ts\n\
                    #EXT-X-DISCONTINUITY\n#EXTINF:4,\nc.ts\n"
                    .to_vec());
            }
            Ok(packet(if url.ends_with("b.ts") {
                2 * timing::HZ
            } else {
                0
            }))
        }
    }
    for order in [[0, 1, 2], [0, 2, 1]] {
        let e = Engine::new(vec![broadcast(PRIMARY, &[])], Arc::new(Breaks));
        let page = e.playlist().unwrap();
        let names: Vec<_> = page.lines().filter(|s| s.ends_with(".ts")).collect();
        for i in order.into_iter().chain([1]) {
            let clip = e.segment(names[i]).unwrap();
            assert_eq!(timing::first_video(&clip), Some(i as i64 * 4 * timing::HZ));
        }
        assert_eq!(e.state.lock().unwrap().last, names[2]);
    }
}

#[test]
fn late_clip_keeps_its_clock_after_a_handoff() {
    for reset in [101, 102] {
        let (feeds, engine) = playing();
        feeds.reset_at.store(reset, Ordering::Relaxed);
        feeds.edge.store(102, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
        engine.segment(names.next().unwrap()).unwrap();
        let older = names.next().unwrap();
        feeds.backup.store(103, Ordering::Relaxed);
        feeds.fail.store(true, Ordering::Relaxed);
        late(&engine, 0.0);
        engine.playlist().unwrap();
        assert_eq!(engine.status()["activeSource"], 2);
        feeds.fail.store(false, Ordering::Relaxed);
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), feeds).unwrap();
        let clip = engine.segment(older).unwrap();
        assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
    }
}

fn assert_reverse_timestamps(engine: &Arc<Engine>, page: &str, edge: i64) {
    let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
    let newest = names.next().unwrap();
    let older = names.next().unwrap();
    for (name, n) in [(newest, edge), (older, edge - 1)].repeat(2) {
        let clip = engine.segment(name).unwrap();
        assert_eq!(timing::first_video(&clip), Some(n * TICKS));
        assert_eq!(engine.state.lock().unwrap().last, newest);
    }
}

#[test]
fn an_out_of_order_read_uses_the_current_clock_after_a_reset() {
    let (feeds, engine) = playing_with(&[PRIMARY]);
    feeds.reset_at.store(101, Ordering::Relaxed);
    feeds.edge.store(101, Ordering::Relaxed);
    let first = engine.playlist().unwrap();
    engine.segment(first.lines().last().unwrap()).unwrap();
    feeds.edge.store(103, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    assert_reverse_timestamps(&engine, &page, 103);
}

#[test]
fn live_edge_mirror_keeps_the_local_clock_after_an_emergency_switch() {
    for trailing in [false, true] {
        let (feeds, engine) = playing();
        engine.state.lock().unwrap().play_until = Some(Instant::now());
        feeds.fail.store(true, Ordering::Relaxed);
        feeds.backup.store(101, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        assert_eq!(engine.status()["emergencySwitches"], 1);
        engine.segment(page.lines().last().unwrap()).unwrap();
        let mirror = if trailing {
            "https://hs.embedse.com/lag/list.m3u8"
        } else {
            "https://hs.embedse.com/c/list.m3u8"
        };
        {
            let mut state = engine.state.lock().unwrap();
            state.peers[1].backups = broadcast(SECONDARY, &[mirror]).backups.into();
            state.play_until = Some(Instant::now());
        }
        feeds.missing_clip.store(true, Ordering::Relaxed);
        feeds
            .backup
            .store(if trailing { 103 } else { 102 }, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        let mut clips = page.lines().rev().filter(|l| l.ends_with(".ts"));
        let last = clips.next().unwrap();
        let next = if trailing {
            clips.next().unwrap()
        } else {
            last
        };
        let data = engine.segment(next).unwrap();
        assert_eq!(timing::first_video(&data), Some(102 * TICKS));
        assert_eq!(
            engine.state.lock().unwrap().peers[1].url,
            if trailing { SECONDARY } else { mirror }
        );
        if trailing {
            assert_eq!(
                timing::first_video(&engine.segment(last).unwrap()),
                Some(103 * TICKS)
            );
        }
    }
}

#[test]
fn handoff_tries_a_standby_mirror_after_its_primary_fails() {
    for standby in ["https://hs.embedse.com/offline/list.m3u8", SECONDARY] {
        let (feeds, engine) = playing_with(&[PRIMARY, standby]);
        let mirror = "https://hs.embedse.com/c/list.m3u8";
        engine.state.lock().unwrap().peers[1].backups =
            broadcast(standby, &[mirror]).backups.into();
        feeds.backup.store(102, Ordering::Relaxed);
        feeds.fail.store(true, Ordering::Relaxed);
        feeds.missing_clip.store(true, Ordering::Relaxed);
        late(&engine, 0.0);
        let page = engine.playlist().unwrap();
        let next = page.lines().find(|s| s.ends_with(".ts")).unwrap();
        let clip = engine.segment(next).unwrap();
        assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
        let s = engine.state.lock().unwrap();
        assert_eq!(s.active, Some(1));
        assert_eq!(s.peers[1].url, mirror);
        assert_eq!(s.peers[1].previous, [standby]);
        assert!(s.peers[1].backups.is_empty());
    }
}

#[test]
fn a_real_ending_does_not_probe_unverified_standby_mirrors() {
    let (feeds, engine) = playing_with(&[PRIMARY, "https://hs.embedse.com/offline/list.m3u8"]);
    engine.state.lock().unwrap().peers[1].backups = broadcast(PRIMARY, &[SECONDARY]).backups.into();
    feeds.backup.store(101, Ordering::Relaxed);
    feeds.ended.store(true, Ordering::Relaxed);
    assert!(engine.playlist().unwrap().contains("#EXT-X-ENDLIST"));
    assert_eq!(feeds.backup_pages.load(Ordering::Relaxed), 0);
}

#[test]
fn unavailable_feed_does_not_block_same_source_mirror_recovery() {
    for live_edge in [false, true] {
        let (feeds, engine) = playing_with_mirror_and_peer(true);
        feeds.edge.store(102, Ordering::Relaxed);
        feeds.backup.store(102, Ordering::Relaxed);
        if !live_edge {
            let page = engine.playlist().unwrap();
            let name = page
                .lines()
                .rev()
                .filter(|s| s.ends_with(".ts"))
                .nth(1)
                .unwrap();
            engine.buffer.retain(&[]);
            feeds.missing_clip.store(true, Ordering::Relaxed);
            assert!(engine.segment(name).is_err());
        } else {
            feeds.missing_clip.store(true, Ordering::Relaxed);
            engine.state.lock().unwrap().play_until = Some(Instant::now());
        }
        let page = engine.playlist().unwrap();
        assert_eq!(engine.state.lock().unwrap().peers[0].url, SECONDARY);
        let name = page
            .lines()
            .rev()
            .filter(|s| s.ends_with(".ts"))
            .nth(1)
            .unwrap();
        assert_eq!(
            timing::first_video(&engine.segment(name).unwrap()),
            Some(101 * TICKS)
        );
    }
}

#[test]
fn a_healthy_playlist_does_not_cancel_an_unresolved_media_failure() {
    let (feeds, engine) = playing();
    feeds.edge.store(102, Ordering::Relaxed);
    feeds.backup.store(103, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    let failed = page
        .lines()
        .rev()
        .filter(|s| s.ends_with(".ts"))
        .nth(1)
        .unwrap();
    engine.buffer.retain(&[]);
    feeds.missing_clip.store(true, Ordering::Relaxed);
    assert!(engine.segment(failed).is_err());
    // Both A/101 and the corresponding B/102 are down, but A's playlist works.
    engine.playlist().unwrap();
    assert_eq!(engine.status()["activeSource"], 1);
    feeds.backup.store(104, Ordering::Relaxed);
    let switched = engine.playlist().unwrap();
    let first = switched.lines().find(|s| s.ends_with(".ts")).unwrap();
    assert_eq!(engine.status()["activeSource"], 2);
    assert_eq!(
        engine.state.lock().unwrap().view.as_ref().unwrap().links[first],
        "https://hs.embedse.com/b/103.ts"
    );
}

#[test]
fn successful_retries_cancel_only_the_recovered_failures() {
    let (feeds, engine) = playing();
    feeds.edge.store(102, Ordering::Relaxed);
    feeds.backup.store(102, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
    let second = names.next().unwrap();
    let first = names.next().unwrap();
    engine.buffer.retain(&[]);
    feeds.fail.store(true, Ordering::Relaxed);
    assert!(engine.segment(first).is_err());
    assert!(engine.segment(second).is_err());
    assert!(engine.state.lock().unwrap().readers.is_empty());
    feeds.fail.store(false, Ordering::Relaxed);
    engine.segment(first).unwrap();
    assert!(engine.state.lock().unwrap().pending);
    engine.segment(second).unwrap();
    engine.playlist().unwrap();
    assert_eq!(engine.status()["activeSource"], 1);
    assert_eq!(engine.status()["emergencySwitches"], 0);
}

#[test]
fn concurrent_segment_failure_survives_playlist_publication() {
    let (feeds, engine) = playing();
    feeds.edge.store(102, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    let name = page
        .lines()
        .rev()
        .filter(|s| s.ends_with(".ts"))
        .nth(1)
        .unwrap()
        .to_owned();
    engine.buffer.retain(&[]);
    feeds.missing_clip.store(true, Ordering::Relaxed);
    let reader = engine.clone();
    *feeds.on_primary_playlist.lock().unwrap() = Some(Box::new(move || {
        assert!(reader.segment(&name).is_err());
        Ok(())
    }));
    feeds.edge.store(103, Ordering::Relaxed);
    engine.playlist().unwrap();
    assert!(engine.state.lock().unwrap().pending);
}

#[test]
fn retired_links_keep_the_channel_alive_after_the_playback_cursor_expires() {
    let (feeds, engine) = playing_with(&[PRIMARY]);
    let page = engine.playlist().unwrap();
    let first = page.lines().find(|line| line.ends_with(".ts")).unwrap();
    feeds.edge.store(101, Ordering::Relaxed);
    engine.playlist().unwrap();
    engine.state.lock().unwrap().last_access = Some(Instant::now() - interval(17.0 * DURATION));
    engine.expire();
    assert!(engine.state.lock().unwrap().last_access.is_none());
    assert!(engine.expires_in().is_some());
    assert!(engine.active());
    assert!(!engine.segment(first).unwrap().is_empty());
    engine
        .state
        .lock()
        .unwrap()
        .retired
        .get_mut(first)
        .unwrap()
        .1 = Instant::now();
    engine.expire();
    assert!(!engine.active());
    assert!(engine.segment(first).is_err());
}

#[test]
fn reopening_an_expired_url_discards_pending_timestamps() {
    let (feeds, engine) = playing_with(&[PRIMARY]);
    feeds.reset_at.store(101, Ordering::Relaxed);
    feeds.edge.store(102, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    engine.segment(page.lines().last().unwrap()).unwrap();
    engine.state.lock().unwrap().last_access = Some(Instant::now() - interval(17.0 * DURATION));
    engine.expire();
    feeds.edge.store(103, Ordering::Relaxed);
    let reopened = engine.playlist().unwrap();
    assert_eq!(reopened.lines().last(), page.lines().last());
    assert_reverse_timestamps(&engine, &reopened, 1);
}

#[test]
fn reopening_an_expired_url_restarts_the_delivery_clock() {
    let (feeds, engine) = playing_with(&[PRIMARY]);
    feeds.edge.store(101, Ordering::Relaxed);
    engine.state.lock().unwrap().last_access = Some(Instant::now() - interval(17.0 * DURATION));
    engine.expire();
    let held = engine.playlist().unwrap();
    engine.segment(held.lines().last().unwrap()).unwrap();
    engine.playlist().unwrap();
    assert_eq!(engine.status()["lastSequence"], 101);
}

#[cfg(feature = "desktop")]
#[test]
fn segment_head_after_expiry_does_not_retain_media_or_restart_playback() {
    let (_, engine) = playing_with(&[PRIMARY]);
    let page = engine.playlist().unwrap();
    let name = page.lines().last().unwrap();
    engine.state.lock().unwrap().last_access = Some(Instant::now() - interval(17.0 * DURATION));
    engine.expire();
    assert!(!engine.segment_head(name).unwrap().is_empty());
    assert!(engine.state.lock().unwrap().readers.is_empty());
    engine.expire();
    assert!(!engine.active());
    assert!(engine.expires_in().is_none());
    assert!(engine.buffer.completed().is_empty());
}

#[cfg(feature = "desktop")]
#[test]
fn restore_rechecks_idle_deadline_and_preserves_lookahead_accounting() {
    let (feeds, engine) = playing_with(&[PRIMARY]);
    let url = "https://hs.embedse.com/a/101.ts";
    let before = engine.status()["mediaBytes"].as_u64().unwrap();
    engine.buffer.prefetch(url);
    let clip = engine.buffer.fetch(url, None, SOCKET_TIMEOUT).unwrap();
    let restored = Engine::restore(&engine.checkpoint().unwrap(), feeds.clone()).unwrap();
    assert!(
        restored
            .buffer
            .completed()
            .contains_key(&(String::new(), url.into()))
    );
    assert!(restored.status()["mediaBytes"].as_u64().unwrap() >= before + clip.bytes.len() as u64);
    // Model a worker that became ready after the old session's deadline.
    engine.state.lock().unwrap().last_access = Some(Instant::now() - interval(17.0 * DURATION));
    let expired = Engine::restore(&engine.checkpoint().unwrap(), feeds).unwrap();
    assert!(!expired.active());
    assert!(expired.buffer.completed().is_empty());
}

fn broadcast(url: &str, backups: &[&str]) -> Broadcast {
    Broadcast {
        name: url.into(),
        url: url.into(),
        backups: backups
            .iter()
            .map(|&address| provider::Backup {
                origin: "https://www.streameast.ga".into(),
                path: "/fixture".into(),
                name: address.into(),
            })
            .collect(),
    }
}

struct Mirrors {
    offline: AtomicBool,
    wait_for_probe: Option<(mpsc::Sender<()>, Mutex<mpsc::Receiver<()>>)>,
}
impl Loader for Mirrors {
    fn resolve(&self, backup: &provider::Backup) -> Option<provider::PlaylistUrl> {
        Some(backup.name.clone().into())
    }

    fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
        if let Some((tx, rx)) = &self.wait_for_probe {
            if url == SECONDARY {
                rx.lock().unwrap().recv_timeout(SOCKET_TIMEOUT)?;
            } else if url.ends_with(".ts") && url.contains("/a/") {
                tx.send(())?;
                bail!("first feed failed validation")
            }
        }
        if url.contains("/a/") && self.offline.load(Ordering::Relaxed) {
            bail!("offline")
        }
        if url.ends_with(".m3u8") {
            let seq = if url.contains("/stale/") { 9 } else { 10 };
            let end = if url.contains("/ended/") {
                "#EXTINF:1,\n4.ts\n#EXT-X-ENDLIST\n"
            } else {
                ""
            };
            // Equivalent mirrors may anchor their program date on different clips.
            let (first, second) = if url == SECONDARY {
                ("", "#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:02.006Z\n")
            } else {
                ("#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:01.006Z\n", "")
            };
            return Ok(format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{seq}\n\
                {first}#EXTINF:1,\n1.ts\n{second}#EXTINF:1,\n2.ts\n#EXTINF:1,\n3.ts\n{end}"
            )
            .into_bytes());
        }
        if url.contains("/broken/") || url.ends_with("/missing-first/1.ts") {
            bail!("missing media")
        }
        let start = if url.contains("/b/") { TICKS } else { 0 };
        Ok(packet(
            start
                + if url.ends_with("/3.ts") {
                    timing::HZ
                } else {
                    0
                },
        ))
    }
}

#[test]
fn a_failed_live_mirror_keeps_the_recordings_validated_first_clip() {
    let recording = "https://hs.embedse.com/ended/a/list.m3u8";
    let broken = "https://hs.embedse.com/broken/list.m3u8";
    let loader = Arc::new(Mirrors {
        offline: false.into(),
        wait_for_probe: None,
    });
    let engine = Engine::new(
        vec![broadcast(
            "https://hs.embedse.com/broken/primary/list.m3u8",
            &[recording, broken],
        )],
        loader.clone(),
    );
    let page = engine.playlist().unwrap();
    assert!(page.contains("#EXT-X-ENDLIST"));
    // The recording was playable during validation but has since gone offline.
    loader.offline.store(true, Ordering::Relaxed);
    let first = page.lines().find(|line| line.ends_with(".ts")).unwrap();
    engine.segment(first).unwrap();
}

#[test]
fn live_mirrors_take_priority_over_finished_playlists() {
    let ended = "https://hs.embedse.com/ended/list.m3u8";
    let incomplete = "https://hs.embedse.com/ended/missing-first/list.m3u8";
    let broken = "https://hs.embedse.com/broken/list.m3u8";
    for (primary, backups, expected) in [
        (ended, vec![SECONDARY], SECONDARY),
        (ended, vec![broken], ended),
        (ended, vec![incomplete], ended),
        (PRIMARY, vec![ended, SECONDARY], SECONDARY),
        (PRIMARY, vec![ended, broken], ended),
    ] {
        let loader = Arc::new(Mirrors {
            offline: false.into(),
            wait_for_probe: None,
        });
        let engine = Engine::new(vec![broadcast(primary, &backups)], loader.clone());
        if primary == PRIMARY {
            engine.playlist().unwrap();
            loader.offline.store(true, Ordering::Relaxed);
        }
        let page = engine.playlist().unwrap();
        assert_eq!(engine.state.lock().unwrap().peers[0].url, expected);
        assert_eq!(page.contains("#EXT-X-ENDLIST"), expected == ended);
        if expected == ended {
            let first = page.lines().find(|line| line.ends_with(".ts")).unwrap();
            engine.segment(first).unwrap();
        }
    }
}

#[test]
fn a_miss_does_not_discard_the_recording_for_later_clips() {
    let loader = Arc::new(Mirrors {
        offline: false.into(),
        wait_for_probe: None,
    });
    let backup = "https://hs.embedse.com/ended/missing-first/list.m3u8";
    let engine = Engine::new(vec![broadcast(PRIMARY, &[backup])], loader.clone());
    let page = engine.playlist().unwrap();
    let mut clips = page.lines().filter(|line| line.ends_with(".ts"));
    engine.buffer.retain(&[]);
    loader.offline.store(true, Ordering::Relaxed);
    assert!(engine.segment(clips.next().unwrap()).is_err());
    engine.segment(clips.next().unwrap()).unwrap();
    assert_eq!(engine.state.lock().unwrap().peers[0].url, PRIMARY);
}

#[test]
fn a_finished_mirror_can_rescue_a_clip_without_ending_live_playback() {
    let loader = Arc::new(Mirrors {
        offline: false.into(),
        wait_for_probe: None,
    });
    let ended = "https://hs.embedse.com/ended/list.m3u8";
    let engine = Engine::new(vec![broadcast(PRIMARY, &[ended])], loader.clone());
    let page = engine.playlist().unwrap();
    let clip = page
        .lines()
        .filter(|line| line.ends_with(".ts"))
        .nth(1)
        .unwrap();
    loader.offline.store(true, Ordering::Relaxed);
    engine.segment(clip).unwrap();
    loader.offline.store(false, Ordering::Relaxed);
    assert!(!engine.playlist().unwrap().contains("#EXT-X-ENDLIST"));
    assert_eq!(engine.state.lock().unwrap().peers[0].url, PRIMARY);
    // A queued failure repaired on reload also needs the recovery URL
    // for a later GET, even when the temporary media cache is gone.
    let last = page.lines().last().unwrap();
    engine.state.lock().unwrap().segment_failed(0, last);
    assert!(!engine.playlist().unwrap().contains("#EXT-X-ENDLIST"));
    engine.buffer.retain(&[]);
    loader.offline.store(true, Ordering::Relaxed);
    engine.segment(last).unwrap();
    assert_eq!(engine.state.lock().unwrap().peers[0].url, PRIMARY);
}

#[test]
fn failed_validation_still_uses_a_late_playlist() {
    let (tx, rx) = mpsc::channel();
    let engine = Engine::new(
        vec![broadcast(PRIMARY, &[]), broadcast(SECONDARY, &[])],
        Arc::new(Mirrors {
            offline: false.into(),
            wait_for_probe: Some((tx, Mutex::new(rx))),
        }),
    );
    engine.playlist().unwrap();
    assert_eq!(engine.status()["activeSource"], 2);
}

#[test]
fn startup_tries_the_next_mirror_when_the_first_has_no_media() {
    let engine = Engine::new(
        vec![broadcast(
            PRIMARY,
            &["https://hs.embedse.com/broken/list.m3u8", SECONDARY],
        )],
        Arc::new(Mirrors {
            offline: true.into(),
            wait_for_probe: None,
        }),
    );
    engine.playlist().unwrap();
    assert_eq!(engine.state.lock().unwrap().peers[0].url, SECONDARY);
}

#[test]
fn a_sliding_mirror_must_serve_the_next_clip_not_just_the_newest() {
    let (feeds, engine) = playing_with(&[PRIMARY]);
    feeds.edge.store(101, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    engine.segment(page.lines().last().unwrap()).unwrap();
    feeds.edge.store(103, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    let next = page
        .lines()
        .rev()
        .filter(|s| s.ends_with(".ts"))
        .nth(1)
        .unwrap();
    engine.state.lock().unwrap().peers[0].backups = broadcast(PRIMARY, &[SECONDARY]).backups.into();
    // The mirror has dropped 101. Its first clip 102 is missing but 116 works.
    feeds.backup.store(116, Ordering::Relaxed);
    feeds.fail.store(true, Ordering::Relaxed);
    feeds.missing_clip.store(true, Ordering::Relaxed);
    engine.buffer.retain(&[]);
    late(&engine, 0.0);
    let _ = engine.playlist();
    feeds.fail.store(false, Ordering::Relaxed);
    assert_eq!(engine.state.lock().unwrap().peers[0].url, PRIMARY);
    assert_eq!(
        timing::first_video(&engine.segment(next).unwrap()),
        Some(102 * TICKS)
    );
}

fn playing_with_mirror() -> (Arc<Feeds>, Arc<Engine>) {
    playing_with_mirror_and_peer(false)
}

fn playing_with_mirror_and_peer(offline_peer: bool) -> (Arc<Feeds>, Arc<Engine>) {
    let (feeds, engine) = if offline_peer {
        playing_with(&[PRIMARY, "https://hs.embedse.com/offline/list.m3u8"])
    } else {
        playing_with(&[PRIMARY])
    };
    engine.state.lock().unwrap().peers[0].backups = broadcast(PRIMARY, &[SECONDARY]).backups.into();
    (feeds, engine)
}

#[test]
fn a_playlist_mirror_keeps_the_startup_reserve_until_the_first_get() {
    let feeds = test_feeds();
    let e = Engine::new(vec![broadcast(PRIMARY, &[SECONDARY])], feeds.clone());
    e.playlist().unwrap();
    assert_eq!(e.status()["lastSequence"], 99);
    feeds.fail.store(true, Ordering::Relaxed);
    let mirror = e.playlist().unwrap();
    assert_eq!(e.status()["lastSequence"], 99);
    assert_eq!(e.playlist().unwrap(), mirror);
    e.segment(mirror.lines().last().unwrap()).unwrap();
    e.playlist().unwrap();
    assert_eq!(e.status()["lastSequence"], 100);
}

#[test]
fn a_live_mirror_can_advance_after_the_first_stall_check() {
    let (feeds, engine) = playing_with_mirror();
    late(&engine, 0.0);
    engine.playlist().unwrap();
    assert_eq!(feeds.backup_pages.load(Ordering::Relaxed), 1);
    feeds.backup.store(101, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    assert_eq!(engine.state.lock().unwrap().peers[0].url, SECONDARY);
    assert_eq!(
        timing::first_video(&engine.segment(page.lines().last().unwrap()).unwrap()),
        Some(101 * TICKS)
    );
}

#[test]
fn a_mirror_successor_must_respect_known_program_dates() {
    struct Dated {
        ended: AtomicBool,
        start: &'static str,
        reset: i8,
        later_break: bool,
    }
    impl Loader for Dated {
        fn resolve(&self, _: &provider::Backup) -> Option<provider::PlaylistUrl> {
            Some(SECONDARY.into())
        }
        fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
            if url.ends_with(".ts") {
                return Ok(packet(TICKS));
            }
            if url == SECONDARY && self.start.is_empty() {
                // A mirror can omit program dates while still listing the last clip.
                return Ok(
                    b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:100\n\
                    #EXTINF:4,\n100.ts\n#EXTINF:4,\n101.ts\n"
                        .to_vec(),
                );
            }
            let (seq, start, end) = if url == PRIMARY {
                (
                    100,
                    "00",
                    if self.ended.load(Ordering::Relaxed) {
                        "#EXT-X-ENDLIST\n"
                    } else {
                        ""
                    },
                )
            } else {
                (101, self.start, "")
            };
            let reset = match (url, self.reset) {
                (SECONDARY, 1) => "#EXT-X-DISCONTINUITY\n",
                (PRIMARY, -1) => "#EXT-X-DISCONTINUITY-SEQUENCE:1\n",
                _ => "",
            };
            let mut page = format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:{seq}\n\
                {reset}#EXT-X-PROGRAM-DATE-TIME:2026-12-26T12:00:{start}Z\n#EXTINF:4,\n{seq}.ts\n{end}"
            );
            if self.later_break && url == SECONDARY {
                page += "#EXT-X-DISCONTINUITY\n#EXTINF:4,\n102.ts\n";
            }
            Ok(page.into_bytes())
        }
    }
    for (start, reset, accepted) in [
        ("00", 0, false),
        ("02", 0, false),
        ("08", 0, false),
        ("04", 0, true),
        ("04.001", 0, true),
        ("", 0, true),
        ("00", 1, true),
        ("00", -1, false),
    ] {
        for (ended, later_break) in [(true, false), (false, false), (true, true), (false, true)] {
            let loader = Arc::new(Dated {
                ended: false.into(),
                start,
                reset,
                later_break,
            });
            let engine = Engine::new(vec![broadcast(PRIMARY, &[SECONDARY])], loader.clone());
            let first = engine.playlist().unwrap();
            engine.segment(first.lines().last().unwrap()).unwrap();
            loader.ended.store(ended, Ordering::Relaxed);
            late(&engine, 0.0);
            let page = engine.playlist().unwrap();
            assert_eq!(
                engine.state.lock().unwrap().peers[0].url == SECONDARY,
                accepted,
                "{start} reset {reset} ended {ended} later_break {later_break}"
            );
            assert_eq!(page.contains("#EXT-X-ENDLIST"), ended && !accepted);
        }
    }
}

#[test]
fn an_ended_reload_yields_only_to_an_advancing_playable_mirror() {
    for edge in [100, 101, 116] {
        let (feeds, engine) = playing_with_mirror();
        feeds.ended.store(true, Ordering::Relaxed);
        feeds.backup.store(edge, Ordering::Relaxed);
        // The sliding mirror at 116 starts at 102, skipping the next clip.
        let page = engine.playlist().unwrap();
        assert_eq!(page.contains("#EXT-X-ENDLIST"), edge != 101);
        assert_eq!(
            engine.state.lock().unwrap().peers[0].url,
            if edge == 101 { SECONDARY } else { PRIMARY }
        );
    }
}

#[test]
fn a_playable_continuation_stops_the_mirror_search() {
    let (feeds, engine) = playing_with(&[PRIMARY]);
    let spare = "https://hs.embedse.com/c/list.m3u8";
    engine.state.lock().unwrap().peers[0].backups =
        broadcast(PRIMARY, &[SECONDARY, spare]).backups.into();
    feeds.edge.store(101, Ordering::Relaxed);
    feeds.ended.store(true, Ordering::Relaxed);
    feeds.backup.store(102, Ordering::Relaxed);
    assert!(!engine.playlist().unwrap().contains("#EXT-X-ENDLIST"));
    assert_eq!(feeds.backup_pages.load(Ordering::Relaxed), 1);
    assert_eq!(engine.state.lock().unwrap().peers[0].backups.len(), 2);
}

#[test]
fn a_missing_playlist_does_not_erase_a_known_ending() {
    for (gap, stale) in [(false, false), (true, false), (true, true)] {
        let (feeds, engine) = playing_with_mirror();
        feeds.edge.store(101, Ordering::Relaxed);
        feeds.ended.store(true, Ordering::Relaxed);
        feeds.backup.store(116, Ordering::Relaxed);
        let tail = engine.playlist().unwrap();
        assert!(!tail.contains("#EXT-X-ENDLIST"));
        // An older page and an unavailable page must both preserve the tail.
        feeds.edge.store(100, Ordering::Relaxed);
        late(&engine, 0.0);
        assert_eq!(engine.playlist().unwrap(), tail);
        feeds.fail.store(true, Ordering::Relaxed);
        late(&engine, 0.0);
        assert_eq!(engine.playlist().unwrap(), tail);
        feeds.fail.store(false, Ordering::Relaxed);
        let last = engine.segment(tail.lines().last().unwrap()).unwrap();
        assert_eq!(timing::first_video(&last), Some(101 * TICKS));
        feeds.fail.store(!stale, Ordering::Relaxed);
        feeds.edge.store(101, Ordering::Relaxed);
        feeds.ended.store(false, Ordering::Relaxed);
        late(&engine, 0.0);
        if gap {
            feeds.backup.store(117, Ordering::Relaxed);
        }
        let page = engine.playlist().unwrap();
        assert_eq!(page.contains("#EXT-X-ENDLIST"), gap);
        assert_eq!(
            engine.state.lock().unwrap().peers[0].url,
            if gap { PRIMARY } else { SECONDARY }
        );
    }
}

#[test]
fn a_sliding_mirror_does_not_skip_the_final_primary_clip() {
    let (feeds, engine) = playing_with_mirror();
    feeds.edge.store(101, Ordering::Relaxed);
    feeds.ended.store(true, Ordering::Relaxed);
    feeds.backup.store(116, Ordering::Relaxed);
    assert!(!engine.playlist().unwrap().contains("#EXT-X-ENDLIST"));
    let page = engine.playlist().unwrap();
    assert!(!page.contains("#EXT-X-ENDLIST"));
    assert!(!page.contains("#EXT-X-PLAYLIST-TYPE:VOD"));
    assert_eq!(engine.state.lock().unwrap().peers[0].url, PRIMARY);
    let clip = engine.segment(page.lines().last().unwrap()).unwrap();
    assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
    let page = engine.playlist().unwrap();
    let first = page.lines().find(|line| line.ends_with(".ts")).unwrap();
    let clip = engine.segment(first).unwrap();
    assert_eq!(timing::first_video(&clip), Some(102 * TICKS));
    assert_eq!(engine.state.lock().unwrap().peers[0].url, SECONDARY);
}

#[test]
fn an_ending_feed_can_supply_a_broken_mirror_clip_before_the_switch() {
    let (feeds, engine) = playing_with_mirror();
    feeds.edge.store(101, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    engine.segment(page.lines().last().unwrap()).unwrap();
    feeds.edge.store(102, Ordering::Relaxed);
    feeds.ended.store(true, Ordering::Relaxed);
    feeds.backup.store(103, Ordering::Relaxed);
    // Only the primary can serve 102, and only the mirror can serve 103.
    feeds.missing_clip.store(true, Ordering::Relaxed);
    for n in [102, 103] {
        let page = engine.playlist().unwrap();
        assert!(!page.contains("#EXT-X-ENDLIST"));
        let clip = engine.segment(page.lines().last().unwrap()).unwrap();
        assert_eq!(timing::first_video(&clip), Some(n * TICKS));
    }
    assert_eq!(engine.state.lock().unwrap().peers[0].url, SECONDARY);
}

#[test]
fn a_failed_tail_read_cannot_trigger_an_unverified_cut() {
    let (feeds, engine) = playing_with(&[PRIMARY, "https://hs.embedse.com/c/list.m3u8"]);
    engine.state.lock().unwrap().peers[0].backups = broadcast(PRIMARY, &[SECONDARY]).backups.into();
    feeds.edge.store(102, Ordering::Relaxed);
    feeds.ended.store(true, Ordering::Relaxed);
    // The live mirror starts at 103. Only the primary can serve its own tail.
    feeds.backup.store(117, Ordering::Relaxed);
    feeds.missing_clip.store(true, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    assert!(!page.contains("#EXT-X-ENDLIST"));
    let mut tail = page.lines().rev().filter(|s| s.ends_with(".ts"));
    let last = tail.next().unwrap();
    let first = tail.next().unwrap();
    assert!(engine.segment(first).is_err());
    feeds.missing_clip.store(false, Ordering::Relaxed);
    let retry = engine.playlist().unwrap();
    assert_eq!(engine.status()["activeSource"], 1);
    assert!(retry.contains(first) && retry.contains(last));
    for (name, sequence) in [(first, 101), (last, 102)] {
        assert_eq!(
            timing::first_video(&engine.segment(name).unwrap()),
            Some(sequence * TICKS)
        );
    }
    let page = engine.playlist().unwrap();
    let next = page.lines().find(|s| s.ends_with(".ts")).unwrap();
    assert_eq!(
        timing::first_video(&engine.segment(next).unwrap()),
        Some(103 * TICKS)
    );
}

#[test]
fn a_single_clip_rescue_preserves_the_rest_of_the_ending_feed() {
    for (reload, peer) in [(false, false), (true, false), (true, true)] {
        let (feeds, engine) = if peer {
            let (feeds, engine) = playing_with(&[PRIMARY, "https://hs.embedse.com/c/list.m3u8"]);
            engine.state.lock().unwrap().peers[0].backups =
                broadcast(PRIMARY, &[SECONDARY]).backups.into();
            (feeds, engine)
        } else {
            playing_with_mirror()
        };
        feeds.edge.store(102, Ordering::Relaxed);
        feeds.ended.store(true, Ordering::Relaxed);
        feeds.backup.store(103, Ordering::Relaxed);
        // The mirror has 101 and 103, but only the original has 102.
        feeds.missing_clip.store(true, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
        let final_clip = names.next().unwrap();
        let rescued = engine.segment(names.next().unwrap()).unwrap();
        assert_eq!(timing::first_video(&rescued), Some(101 * TICKS));
        if reload {
            engine.playlist().unwrap();
        }
        let original = engine.segment(final_clip).unwrap();
        assert_eq!(timing::first_video(&original), Some(102 * TICKS));
        let next = engine.playlist().unwrap();
        let continued = engine.segment(next.lines().last().unwrap()).unwrap();
        assert_eq!(timing::first_video(&continued), Some(103 * TICKS));
    }
}

#[test]
fn every_trailing_mirror_download_expires_after_a_playlist_retry() {
    let (feeds, engine) = playing_with(&[PRIMARY]);
    let third = "https://hs.embedse.com/c/list.m3u8";
    engine.state.lock().unwrap().peers[0].backups =
        broadcast(PRIMARY, &[SECONDARY, third]).backups.into();
    feeds.edge.store(102, Ordering::Relaxed);
    feeds.missing_clip.store(true, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    let next = page
        .lines()
        .rev()
        .filter(|s| s.ends_with(".ts"))
        .nth(1)
        .unwrap();
    assert!(engine.segment(next).is_err());
    // Both mirrors now have 101, but neither can take over at 102.
    // The primary slides past the cursor during the playlist retry.
    feeds.backup.store(101, Ordering::Relaxed);
    assert_rescue_expires(&feeds, &engine, next);
    assert_eq!(feeds.backup_clips.load(Ordering::Relaxed), 3);
}

#[test]
fn a_trailing_mirror_can_supply_one_clip_without_rewinding_the_playlist() {
    for preflight in [false, true] {
        let (feeds, engine) = playing_with_mirror_and_peer(preflight);
        feeds.edge.store(102, Ordering::Relaxed);
        feeds.backup.store(101, Ordering::Relaxed);
        feeds.missing_clip.store(true, Ordering::Relaxed);
        late(&engine, 0.0);
        let page = engine.playlist().unwrap();
        let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
        let newest = names.next().unwrap();
        let next = names.next().unwrap();
        for (name, n) in [(next, 101), (newest, 102)] {
            let clip = engine.segment(name).unwrap();
            assert_eq!(timing::first_video(&clip), Some(n * TICKS));
        }
        let s = engine.state.lock().unwrap();
        assert_eq!(s.peers[0].url, PRIMARY);
        assert_eq!(s.view.as_ref().unwrap().edge().sequence, Some(102));
        assert!(s.view.as_ref().unwrap().links[next].ends_with("/a/101.ts"));
    }
}

#[test]
fn a_dated_trailing_mirror_can_rescue_a_clip_without_taking_over() {
    struct Dated;
    impl Loader for Dated {
        fn resolve(&self, backup: &provider::Backup) -> Option<provider::PlaylistUrl> {
            Some(backup.name.clone().into())
        }
        fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
            if url.ends_with(".m3u8") {
                let mut page = String::from(
                    "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n",
                );
                let (host, count) = if url == PRIMARY {
                    ("hs", 3)
                } else {
                    ("cdn", 2)
                };
                for i in 0..count {
                    page += &format!("#EXTINF:4,\nhttps://{host}.embedse.com/{i}.ts\n");
                }
                return Ok(page.into_bytes());
            }
            let pos = match url {
                "https://hs.embedse.com/0.ts" => 0,
                "https://cdn.embedse.com/1.ts" => 1,
                "https://hs.embedse.com/2.ts" => 2,
                _ => bail!("missing clip"),
            };
            Ok(packet(pos * 4 * timing::HZ))
        }
    }
    let e = Engine::new(vec![broadcast(PRIMARY, &[SECONDARY])], Arc::new(Dated));
    let page = e.playlist().unwrap();
    let clips = page.lines().filter(|line| line.ends_with(".ts"));
    for (i, clip) in clips.enumerate() {
        assert_eq!(
            timing::first_video(&e.segment(clip).unwrap()),
            Some(i as i64 * 4 * timing::HZ)
        );
    }
    assert_eq!(e.playlist().unwrap(), page);
    assert_eq!(e.state.lock().unwrap().peers[0].url, PRIMARY);
}

#[test]
fn consecutive_switches_keep_all_advertised_fallbacks_until_expiry() {
    let (feeds, engine) = playing_with(&[PRIMARY]);
    let third = "https://hs.embedse.com/c/list.m3u8";
    engine.state.lock().unwrap().peers[0].backups =
        broadcast(PRIMARY, &[SECONDARY, third]).backups.into();
    feeds.edge.store(103, Ordering::Relaxed);
    feeds.backup.store(103, Ordering::Relaxed);
    feeds.split_clips.store(true, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
    let original = names.next().unwrap();
    let second = names.next().unwrap();
    let first = names.next().unwrap();
    for (name, n) in [(first, 101), (second, 102), (original, 103)] {
        let clip = engine.segment(name).unwrap();
        assert_eq!(timing::first_video(&clip), Some(n * TICKS));
    }
    feeds.backup.store(118, Ordering::Relaxed);
    engine.playlist().unwrap();
    #[cfg(feature = "desktop")]
    let engine = Engine::restore(&engine.checkpoint().unwrap(), feeds).unwrap();
    engine.buffer.retain(&[]);
    assert_eq!(
        timing::first_video(&engine.segment(original).unwrap()),
        Some(103 * TICKS)
    );
    let mut s = engine.state.lock().unwrap();
    s.retired.get_mut(original).unwrap().1 = Instant::now();
    s.prune(&engine.buffer);
    assert!(!s.fallback_links.contains_key(original));
}

#[test]
#[cfg(feature = "desktop")]
fn segment_head_can_check_a_mirror_without_starting_a_switch() {
    for expire in [false, true] {
        let (feeds, engine) = playing_with_mirror();
        feeds.edge.store(102, Ordering::Relaxed);
        feeds.backup.store(102, Ordering::Relaxed);
        feeds.missing_clip.store(true, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        let next = page
            .lines()
            .rev()
            .filter(|s| s.ends_with(".ts"))
            .nth(1)
            .unwrap();
        let cursor = engine.state.lock().unwrap().cursor();
        let head = engine.segment_head(next).unwrap();
        {
            let s = engine.state.lock().unwrap();
            assert_eq!(s.cursor(), cursor);
            assert!(!s.pending);
            assert_eq!(s.peers[0].url, PRIMARY);
            assert_eq!(s.peers[0].backups.len(), 1);
        }
        if expire {
            assert_rescue_expires(&feeds, &engine, next);
        } else {
            // An older worker saved HEAD rescues by mirror URL alone.
            // The first GET after the transfer cannot rely on either server.
            struct Offline;
            impl Loader for Offline {
                fn read(&self, _: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
                    bail!("offline")
                }
            }
            let data = engine.checkpoint().unwrap();
            let line = data.iter().position(|b| *b == b'\n').unwrap();
            let header: Value = serde_json::from_slice(&data[..line]).unwrap();
            let mirror = SECONDARY.replace("list.m3u8", "101.ts");
            assert_eq!(header["schema"], 2);
            assert!(header["cache"].get(&mirror).is_some());
            let engine = Engine::restore(&data, Arc::new(Offline)).unwrap();
            assert_eq!(head.len(), engine.segment(next).unwrap().len());
        }
    }
}

#[test]
fn a_mirror_selected_at_startup_can_still_use_the_original_playlist() {
    for offline in [false, true] {
        let feeds = test_feeds();
        // The first visible playback position is 101, unavailable on A. B lacks 102.
        feeds.edge.store(104, Ordering::Relaxed);
        feeds.backup.store(104, Ordering::Relaxed);
        feeds.missing_clip.store(true, Ordering::Relaxed);
        feeds.fail.store(offline, Ordering::Relaxed);
        let engine = Engine::new(vec![broadcast(PRIMARY, &[SECONDARY])], feeds.clone());
        let page = engine.playlist().unwrap();
        assert_eq!(engine.state.lock().unwrap().peers[0].url, SECONDARY);
        feeds.fail.store(false, Ordering::Relaxed);
        let clips: Vec<_> = page.lines().filter(|l| l.ends_with(".ts")).collect();
        for (name, seq) in clips[clips.len() - 3..].iter().zip([101, 102, 103]) {
            let data = engine.segment(name).unwrap();
            assert_eq!(timing::first_video(&data), Some(seq * TICKS));
        }
    }
}

#[test]
fn a_mirror_can_return_to_the_original_playlist_for_future_clips() {
    for stalled in [false, true] {
        let (feeds, engine) = playing_with_mirror();
        feeds.edge.store(101, Ordering::Relaxed);
        feeds.backup.store(101, Ordering::Relaxed);
        feeds.missing_clip.store(true, Ordering::Relaxed);
        let play_edge = |engine: &Arc<Engine>| {
            let page = engine.playlist().unwrap();
            timing::first_video(&engine.segment(page.lines().last().unwrap()).unwrap())
        };
        assert_eq!(play_edge(&engine), Some(101 * TICKS));
        assert_eq!(engine.state.lock().unwrap().peers[0].url, SECONDARY);
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), feeds.clone()).unwrap();
        feeds.edge.store(102, Ordering::Relaxed);
        if stalled {
            late(&engine, 0.0);
        } else {
            feeds.backup.store(102, Ordering::Relaxed);
        }
        assert_eq!(play_edge(&engine), Some(102 * TICKS));
        assert_eq!(engine.state.lock().unwrap().peers[0].url, PRIMARY);
    }
}

#[test]
fn a_live_mirror_switch_keeps_usable_original_clip_links() {
    for expire_during_read in [false, true] {
        let (feeds, engine) = playing_with_mirror();
        feeds.edge.store(102, Ordering::Relaxed);
        feeds.backup.store(102, Ordering::Relaxed);
        feeds.missing_clip.store(true, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
        let newest = names.next().unwrap();
        let older = names.next().unwrap();
        let rescued = engine.segment(older).unwrap();
        assert_eq!(timing::first_video(&rescued), Some(101 * TICKS));
        engine.playlist().unwrap();
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), feeds.clone()).unwrap();
        let original = engine.segment(newest).unwrap();
        assert_eq!(timing::first_video(&original), Some(102 * TICKS));
        feeds.backup.store(118, Ordering::Relaxed);
        engine.playlist().unwrap();
        engine.buffer.retain(&[]);
        let original_url = engine.state.lock().unwrap().fallback_links[newest][0].clone();
        let expire = |clip: &str| {
            let reader = engine.clone();
            let name = clip.to_owned();
            move || {
                let mut s = reader.state.lock().unwrap();
                s.retired.get_mut(&name).unwrap().1 = Instant::now();
                s.prune(&reader.buffer);
                assert!(!s.fallback_links.contains_key(&name));
            }
        };
        let read = || engine.segment(newest).unwrap();
        let rescued = if expire_during_read {
            // The failed mirror releases the original download only after expiry.
            *feeds.on_backup_clip.lock().unwrap() = Some(Box::new(expire(newest)));
            read()
        } else {
            // An older clip expires while the mirror is failing. The
            // already downloaded original is still valid for this request.
            let cached = engine
                .buffer
                .fetch_clip(newest, &original_url, SOCKET_TIMEOUT)
                .unwrap();
            *feeds.on_backup_clip.lock().unwrap() = Some(Box::new(expire(older)));
            let bytes = read();
            assert_eq!(bytes.as_ptr(), cached.bytes.as_ptr());
            expire(newest)();
            bytes
        };
        assert_eq!(timing::first_video(&rescued), Some(102 * TICKS));

        // The original URL rescued the retired clip. Its next use is new footage.
        feeds.reset_at.store(102, Ordering::Relaxed);
        let fresh = engine
            .buffer
            .fetch_clip(newest, &original_url, SOCKET_TIMEOUT)
            .unwrap();
        assert_eq!(timing::first_video(&fresh.bytes), Some(0));
    }
}

#[test]
fn an_ended_reload_rechecks_the_mirror_if_playback_advanced() {
    let (feeds, engine) = playing_with_mirror();
    feeds.edge.store(101, Ordering::Relaxed);
    let next = engine
        .playlist()
        .unwrap()
        .lines()
        .last()
        .unwrap()
        .to_owned();
    feeds.ended.store(true, Ordering::Relaxed);
    feeds.backup.store(102, Ordering::Relaxed);
    let reader = engine.clone();
    *feeds.on_backup_clip.lock().unwrap() = Some(Box::new(move || {
        reader.segment(&next).unwrap();
    }));
    assert!(!engine.playlist().unwrap().contains("#EXT-X-ENDLIST"));
    let page = engine.playlist().unwrap();
    assert!(!page.contains("#EXT-X-ENDLIST"));
    let clip = engine.segment(page.lines().last().unwrap()).unwrap();
    assert_eq!(timing::first_video(&clip), Some(102 * TICKS));
}

#[test]
fn a_newer_get_invalidates_a_playlist_mirror_check() {
    let (feeds, engine) = playing_with_mirror();
    feeds.edge.store(102, Ordering::Relaxed);
    feeds.backup.store(102, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
    let newest = names.next().unwrap();
    let next = names.next().unwrap().to_owned();
    engine.buffer.retain(&[]);
    feeds.fail.store(true, Ordering::Relaxed);
    late(&engine, 0.0);
    let reader = engine.clone();
    let source = feeds.clone();
    *feeds.on_backup_clip.lock().unwrap() = Some(Box::new(move || {
        source.fail.store(false, Ordering::Relaxed);
        reader.segment(&next).unwrap();
        source.missing_clip.store(true, Ordering::Relaxed);
    }));
    let _ = engine.playlist();
    assert!(feeds.missing_clip.load(Ordering::Relaxed));
    assert_eq!(engine.state.lock().unwrap().peers[0].url, PRIMARY);
    assert_eq!(engine.state.lock().unwrap().peers[0].backups.len(), 1);
    assert_eq!(
        timing::first_video(&engine.segment(newest).unwrap()),
        Some(102 * TICKS)
    );
}

#[test]
fn an_unplayed_successor_keeps_its_clock_when_retired() {
    for (reset, handoff) in [(101, false), (102, false), (102, true)] {
        let (feeds, engine) = if handoff {
            playing()
        } else {
            playing_with(&[PRIMARY])
        };
        feeds.reset_at.store(reset, Ordering::Relaxed);
        feeds.edge.store(102, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
        let pending = names.next().unwrap();
        let last = names.next().unwrap();
        assert_eq!(
            timing::first_video(&engine.segment(last).unwrap()),
            Some(101 * TICKS)
        );
        if handoff {
            feeds.backup.store(103, Ordering::Relaxed);
            feeds.fail.store(true, Ordering::Relaxed);
            late(&engine, 0.0);
            engine.playlist().unwrap();
            assert_eq!(engine.status()["activeSource"], 2);
            feeds.fail.store(false, Ordering::Relaxed);
        } else {
            // Slide past 101, then 102, before the player collects 102.
            for edge in [118, 119] {
                feeds.edge.store(edge, Ordering::Relaxed);
                engine.playlist().unwrap();
            }
        }
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), feeds).unwrap();
        assert_eq!(
            timing::first_video(&engine.segment(pending).unwrap()),
            Some(102 * TICKS)
        );
        let s = engine.state.lock().unwrap();
        assert_eq!(s.last, if handoff { "" } else { last });
        assert!(s.retired.contains_key(pending));
    }
}

#[test]
fn repeated_uris_keep_distinct_clocks_and_retries_across_a_slide() {
    struct Repeated(Mutex<&'static str>);
    impl Loader for Repeated {
        fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
            if url.ends_with(".m3u8") {
                let clips = *self.0.lock().unwrap();
                let mut page = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:5\n");
                for c in clips.chars() {
                    page += &format!("#EXTINF:4,\n{c}.ts\n");
                }
                return Ok(page.into_bytes());
            }
            let seconds = match url.rsplit('/').next().unwrap() {
                "a.ts" => 0,
                "b.ts" | "d.ts" => 4,
                "c.ts" | "e.ts" => 8,
                _ => unreachable!(),
            };
            Ok(packet(seconds * timing::HZ))
        }
    }
    let source = Arc::new(Repeated(Mutex::new("abcad")));
    let e = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
    let names = |page: String| {
        page.lines()
            .filter(|s| s.ends_with(".ts"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let page = names(e.playlist().unwrap());
    let read = |name: &str| timing::first_video(&e.segment(name).unwrap()).unwrap();
    assert_eq!(page.len(), 4);
    assert_eq!(read(&page[1]), 4 * timing::HZ);
    assert_eq!(read(&page[2]), 8 * timing::HZ);
    assert_eq!(read(&page[3]), 12 * timing::HZ);
    assert_ne!(page[0], page[3]);
    assert_eq!(read(&page[0]), 0);
    *source.0.lock().unwrap() = "bcada";
    let slid = e.playlist().unwrap();
    let playlist = crate::timeline::parse(&slid).unwrap().unwrap();
    let next = names(slid);
    assert_eq!(next[..3], page[1..]);
    assert_eq!(playlist.segments[3].sequence, Some(4));
    assert_eq!(read(&next[3]), 16 * timing::HZ);
    assert_eq!(read(&next[4]), 20 * timing::HZ);
    assert_eq!(read(&page[0]), 0);
    assert_eq!(read(&page[3]), 12 * timing::HZ);
    assert_eq!(names(e.playlist().unwrap()), next);
    #[cfg(feature = "desktop")]
    let e = Engine::restore(&e.checkpoint().unwrap(), source).unwrap();
    let reloaded = crate::timeline::parse(&e.playlist().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(reloaded, playlist);

    // Two different windows can start with the same upstream URL even
    // though no part of the previous tail survived the slide.
    let source = Arc::new(Repeated(Mutex::new("abc")));
    let e = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
    let before = names(e.playlist().unwrap());
    for name in &before {
        e.segment(name).unwrap();
    }
    *source.0.lock().unwrap() = "ade";
    let after = names(e.playlist().unwrap());
    e.segment(&after[0]).unwrap();
    assert_eq!(e.state.lock().unwrap().last, after[0]);
    assert_ne!(after[0], before[0]);
    e.segment(&before[0]).unwrap();
    assert_eq!(e.state.lock().unwrap().last, after[0]);
    assert_eq!(names(e.playlist().unwrap()), after);
}

const REMUX_MIRROR: &str = "https://hs.embedse.com/c/list.m3u8";

#[derive(Default)]
struct Rotating {
    sequence: AtomicU64,
    offline: AtomicBool,
    renewed: AtomicBool,
    not_ready: AtomicBool,
    before_a: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Loader for Rotating {
    fn resolve(&self, backup: &provider::Backup) -> Option<provider::PlaylistUrl> {
        Some(backup.name.clone().into())
    }

    fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
        if url == PRIMARY && self.offline.load(Ordering::Relaxed) {
            bail!("primary playlist offline");
        }
        if url.ends_with("/a.ts?sig=new") {
            return Ok(packet(0));
        }
        if url.ends_with("/a.ts") {
            if self.not_ready.load(Ordering::Relaxed) {
                bail!("successor not ready");
            }
            let hook = self.before_a.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let seq = self.sequence.load(Ordering::Relaxed);
        if url.ends_with("/missing.ts") {
            bail!("missing")
        }
        if url.ends_with("/original.ts") {
            return Ok(packet(0));
        }
        if url.ends_with("/remux.ts") {
            let mut data = packet(0);
            // Different transport continuity counter, identical video payload.
            data[3] += 1;
            return Ok(data);
        }
        if url.ends_with(".ts") {
            let mut data = packet(0);
            *data.last_mut().unwrap() = seq as u8;
            return Ok(data);
        }
        if seq == 9 {
            // Keep position zero listed under a refreshed signature, but
            // assign its previous URL to a different playback position.
            return Ok(
                b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n\
                #EXTINF:4,\na.ts?sig=new\n#EXTINF:4,\nb.ts\n#EXTINF:4,\nc.ts\n#EXTINF:4,\na.ts\n"
                    .to_vec(),
            );
        }
        let base = if seq == 10 { 0 } else { seq };
        let files = match seq {
            10 => "abca",
            0 => "abc",
            1 => "bca",
            6 => "efa",
            7 => "abcde",
            8 => "bcdea",
            _ => "cde",
        };
        let target = if files.len() == 5 { 5 } else { 4 };
        let mut page =
            format!("#EXTM3U\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-MEDIA-SEQUENCE:{base}\n");
        for file in files.chars() {
            let sig = if file == 'a' && self.renewed.load(Ordering::Relaxed) {
                "?sig=new"
            } else {
                ""
            };
            page += &format!("#EXTINF:4,\n/a/{file}.ts{sig}\n");
        }
        if url == REMUX_MIRROR {
            page = page.replacen("/a/a.ts", "/a/remux.ts", 1);
        }
        Ok(page.into_bytes())
    }
}

#[test]
fn startup_reserve_cannot_hide_a_recycled_url_from_a_late_first_get() {
    check_startup_reuse(false);
}

#[test]
fn mirror_startup_reserve_cannot_hide_a_recycled_url() {
    check_startup_reuse(true);
}

fn check_startup_reuse(mirror: bool) {
    let feed = Arc::new(Rotating::default());
    let engine = Engine::new(vec![broadcast(PRIMARY, &[SECONDARY])], feed.clone());
    feed.sequence.store(7, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    let old = page.lines().find(|s| s.ends_with(".ts")).unwrap();
    feed.offline.store(mirror, Ordering::Relaxed);
    feed.sequence.store(8, Ordering::Relaxed);
    let next = engine.playlist().unwrap();
    assert_eq!(next.lines().filter(|s| s.ends_with(".ts")).count(), 4);
    assert!(!next.lines().any(|s| s == old));
    assert!(engine.segment(old).is_err(), "served the hidden live edge");
}

#[test]
fn a_listed_retry_uses_the_refreshed_link_if_the_old_one_moved() {
    let feed = Arc::new(Rotating::default());
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
    let page = engine.playlist().unwrap();
    let old = page
        .lines()
        .find(|s| s.ends_with(".ts"))
        .unwrap()
        .to_owned();
    let original = engine.segment(&old).unwrap();
    engine.buffer.retain(&[]);
    let paused = engine.clone();
    let rotating = feed.clone();
    *feed.before_a.lock().unwrap() = Some(Box::new(move || {
        rotating.sequence.store(9, Ordering::Relaxed);
        let next = paused.playlist().unwrap();
        assert!(next.starts_with(&page));
        assert_eq!(next.lines().filter(|s| s.ends_with(".ts")).count(), 4);
    }));
    assert_eq!(engine.segment(&old).unwrap().last(), original.last());
}

#[test]
fn recovery_skips_a_mirror_that_repeats_a_reassigned_url() {
    for deliver in [true, false] {
        let feed = Arc::new(Rotating::default());
        let engine = Engine::new(
            vec![broadcast(PRIMARY, &[SECONDARY, REMUX_MIRROR])],
            feed.clone(),
        );
        let page = engine.playlist().unwrap();
        let old = page.lines().find(|s| s.ends_with(".ts")).unwrap();
        let original = engine.segment(old).unwrap();
        engine.buffer.retain(&[]);
        // The primary and the first mirror both use a.ts for position 3.
        // Only the second mirror can still supply position 0.
        feed.sequence.store(10, Ordering::Relaxed);
        assert!(engine.playlist().unwrap().starts_with(&page));
        let retry = engine.read_segment(old, deliver).unwrap();
        assert_ne!(retry[3], original[3]);
        assert_eq!(&retry[4..], &original[4..]);
    }
}

#[test]
fn appending_a_new_owner_cannot_replace_a_still_listed_clip() {
    let feed = Arc::new(Rotating::default());
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
    let page = engine.playlist().unwrap();
    let clips: Vec<_> = page.lines().filter(|s| s.ends_with(".ts")).collect();
    for name in &clips {
        assert_eq!(engine.segment(name).unwrap().last(), Some(&0));
    }
    assert!(engine.buffer.cached(clips[0]).is_empty());
    feed.sequence.store(10, Ordering::Relaxed);
    let next = engine.playlist().unwrap();
    assert!(next.starts_with(&page));
    let live = next.lines().last().unwrap();
    assert_ne!(live, clips[0]);
    assert_eq!(engine.segment(live).unwrap().last(), Some(&10));
    if let Ok(retry) = engine.segment(clips[0]) {
        assert_eq!(
            retry.last(),
            Some(&0),
            "served the new edge at position zero"
        );
    }
}

// Letters name upstream URLs, not playback positions. The mirror can
// replace all, some or just one of the original links. X is unavailable.
struct LinkMirror {
    primary: &'static str,
    mirror: Mutex<(u64, &'static str)>,
    deny_c: AtomicBool,
    offline: AtomicBool,
}

impl Loader for LinkMirror {
    fn resolve(&self, backup: &provider::Backup) -> Option<provider::PlaylistUrl> {
        Some(backup.name.clone().into())
    }

    fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
        let offline = self.offline.load(Ordering::Relaxed);
        let (base, files) = match url {
            PRIMARY if offline => bail!("primary playlist offline"),
            PRIMARY | THIRD_FEED => (10, self.primary),
            SECONDARY => *self.mirror.lock().unwrap(),
            _ if self.deny_c.load(Ordering::Relaxed) && url.ends_with("/C.ts") => bail!("offline"),
            _ if url.ends_with("/X.ts") => bail!("missing media"),
            _ => {
                let mut clip = packet(0);
                let base = self.mirror.lock().unwrap().0;
                if offline
                    && ((base == 12 && url.ends_with("/A.ts"))
                        || (base == 13 && url.ends_with("/D.ts")))
                {
                    *clip.last_mut().unwrap() = base as u8;
                }
                return Ok(clip);
            }
        };
        Ok(link_page(base, files))
    }
}

fn link_page(base: u64, files: &str) -> Vec<u8> {
    let mut page = format!("#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:{base}\n");
    for file in files.chars() {
        page += &format!("#EXTINF:4,\n/{file}.ts\n");
    }
    page.into_bytes()
}

fn mirror_links(
    primary: &'static str,
    mirror: &'static str,
    mirror_base: u64,
) -> (Arc<LinkMirror>, Arc<Engine>, String) {
    let feed = Arc::new(LinkMirror {
        primary,
        mirror: Mutex::new((mirror_base, mirror)),
        deny_c: AtomicBool::new(false),
        offline: AtomicBool::new(false),
    });
    let engine = Engine::new(vec![broadcast(PRIMARY, &[SECONDARY])], feed.clone());
    let page = engine.playlist().unwrap();
    (feed, engine, page)
}

#[test]
fn switching_mirrors_preserves_an_intentionally_shared_fallback() {
    for mirror in ["CXX", "BAX"] {
        let (feed, engine, page) = mirror_links("BAA", mirror, 10);
        feed.offline.store(true, Ordering::Relaxed);
        assert_eq!(engine.playlist().unwrap(), page);
        assert_eq!(engine.state.lock().unwrap().peers[0].url, SECONDARY);
        assert_eq!(page.lines().filter(|s| s.ends_with(".ts")).count(), 3);
        for clip in page.lines().filter(|s| s.ends_with(".ts")).skip(1) {
            assert_eq!(engine.segment(clip).unwrap().last(), Some(&0), "{mirror}");
        }
    }
}

#[cfg(feature = "desktop")]
#[test]
fn a_shared_url_keeps_its_earlier_binding_across_a_slide_and_worker_update() {
    let (feed, engine, page) = mirror_links("AAB", "ABC", 11);
    let old = page.lines().find(|line| line.ends_with(".ts")).unwrap();
    engine.buffer.retain(&[]);
    feed.offline.store(true, Ordering::Relaxed);
    let next = engine.playlist().unwrap();
    assert!(!next.lines().any(|line| line == old));
    // The URL was already shared when the first page was published. No
    // cached media or previously delivered bytes are needed to read it.
    engine.buffer.retain(&[]);
    let data = engine.checkpoint().unwrap();
    let restored = Engine::restore(&data, feed.clone()).unwrap();
    assert_eq!(restored.segment(old).unwrap().last(), Some(&0));

    // A worker without assignment history cannot vouch for this copy.
    let line = data.iter().position(|b| *b == b'\n').unwrap();
    let mut header: Value = serde_json::from_slice(&data[..line]).unwrap();
    assert_eq!(header["schema"], 3);
    header["schema"] = json!(2);
    header["state"]
        .as_object_mut()
        .unwrap()
        .remove("reassigned");
    let mut legacy = serde_json::to_vec(&header).unwrap();
    legacy.extend_from_slice(&data[line..]);
    let restored = Engine::restore(&legacy, feed).unwrap();
    assert!(restored.segment(old).is_err());
}

#[test]
fn a_trailing_mirror_can_reassign_a_still_listed_url() {
    let (feed, engine, page) = mirror_links("ABXD", "A", 12);
    let names: Vec<_> = page.lines().filter(|s| s.ends_with(".ts")).collect();
    // After position 10 leaves cache, the trailing mirror rescues
    // position 12 with the same address. The primary stays active.
    assert_eq!(engine.segment(names[0]).unwrap().last(), Some(&0));
    engine.buffer.retain(&[]);
    feed.offline.store(true, Ordering::Relaxed);
    assert_eq!(engine.segment(names[2]).unwrap().last(), Some(&12));
    assert_eq!(engine.state.lock().unwrap().peers[0].url, PRIMARY);
    if let Ok(retry) = engine.segment(names[0]) {
        assert_eq!(retry.last(), Some(&0), "served position 12 at position 10");
    }
}

fn add_verified_feed(feed: &LinkMirror, engine: &Engine, url: &str, index: usize, clip: &[u8]) {
    let mut peer = Peer::new(broadcast(url, &[]));
    let mut s = engine.state.lock().unwrap();
    peer.commit(Loaded::load(feed, &url.into(), s.peers.len()).unwrap());
    let a = &s.view.as_ref().unwrap().window.segments[0];
    let b = &peer.raw.as_ref().unwrap().window.segments[index];
    peer.evidence = Some(alignment::identify(a, clip, b, clip));
    assert!(peer.verified());
    s.peers.push(peer);
}

fn prepare_handoff(
    primary: &'static str,
    initial: &'static str,
) -> (Arc<LinkMirror>, Arc<Engine>, String) {
    let feed = Arc::new(LinkMirror {
        primary,
        mirror: Mutex::new((10, initial)),
        deny_c: AtomicBool::new(false),
        offline: AtomicBool::new(false),
    });
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
    let page = engine.playlist().unwrap();
    let first = page.lines().find(|line| line.ends_with(".ts")).unwrap();
    let last = page.lines().last().unwrap();
    let clip = engine.segment(first).unwrap();
    add_verified_feed(&feed, &engine, SECONDARY, 0, &clip);
    assert!(engine.buffer.cached(last).is_empty());
    feed.offline.store(true, Ordering::Relaxed);
    (feed, engine, page)
}

fn verified_handoff(
    primary: &'static str,
    initial: &'static str,
) -> (Arc<LinkMirror>, Arc<Engine>, String, String) {
    let (feed, engine, page) = prepare_handoff(primary, initial);
    let replacement = engine.playlist().unwrap();
    assert_eq!(engine.status()["activeSource"], 2);
    assert!(!replacement.contains(page.lines().last().unwrap()));
    (feed, engine, page, replacement)
}

#[test]
fn a_verified_handoff_does_not_hide_a_second_url_move() {
    let (feed, engine, _, replacement) = verified_handoff("ABCD", "ABDE");
    check_second_move(feed, engine, &replacement);
}

#[test]
fn ordinary_reloads_do_not_hide_a_second_url_move() {
    let feed = Arc::new(LinkMirror {
        primary: "",
        mirror: Mutex::new((10, "ABCD")),
        offline: AtomicBool::new(true),
        deny_c: AtomicBool::new(false),
    });
    let engine = Engine::new(vec![broadcast(SECONDARY, &[])], feed.clone());
    let page = engine.playlist().unwrap();
    engine
        .segment(page.lines().find(|s| s.ends_with(".ts")).unwrap())
        .unwrap();
    *feed.mirror.lock().unwrap() = (10, "ABDE");
    let replacement = engine.playlist().unwrap();
    engine.buffer.retain(&[]);
    check_second_move(feed, engine, &replacement);
}

fn check_second_move(feed: Arc<LinkMirror>, engine: Arc<Engine>, replacement: &str) {
    // D moved from 13 to 12 and now moves back. The replacement's
    // position 12 has never been downloaded, so it cannot vouch for D.
    let middle = replacement
        .lines()
        .filter(|s| s.ends_with(".ts"))
        .rev()
        .nth(1)
        .unwrap();
    assert!(engine.buffer.cached(middle).is_empty());
    #[cfg(feature = "desktop")]
    let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
    *feed.mirror.lock().unwrap() = (13, "DFG");
    let refreshed = engine.playlist().unwrap();
    assert!(!refreshed.contains(middle));
    let current = refreshed.lines().find(|s| s.ends_with(".ts")).unwrap();
    assert_eq!(engine.segment(current).unwrap().last(), Some(&13));
    if let Ok(bytes) = engine.segment(middle) {
        assert_ne!(bytes.last(), Some(&13), "played 13 on the request for 12");
    }
}

type EncodingHook = Box<dyn FnOnce() -> Result<Vec<u8>> + Send>;

// D is first assigned to 13, moves to 12, then returns to 13. The
// original can return on the same feed or on a newly selected mirror.
struct Returning {
    primary: Mutex<Option<&'static str>>,
    start: AtomicU64,
    during_d: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    during_e: Mutex<Option<EncodingHook>>,
}

impl Loader for Returning {
    fn resolve(&self, backup: &provider::Backup) -> Option<provider::PlaylistUrl> {
        Some(backup.name.clone().into())
    }

    fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
        match url {
            PRIMARY => Ok(link_page(
                self.start.load(Ordering::Relaxed),
                self.primary.lock().unwrap().context("offline")?,
            )),
            SECONDARY => Ok(link_page(10, "ABCDF")),
            _ if url.ends_with("/E.ts") => {
                let callback = self
                    .during_e
                    .lock()
                    .unwrap()
                    .take()
                    .context("missing media")?;
                callback()
            }
            _ if url.ends_with("/D.ts") => {
                let mut clip = packet(0);
                let callback = self.during_d.lock().unwrap().take();
                *clip.last_mut().unwrap() = if let Some(change) = callback {
                    change();
                    12
                } else {
                    13
                };
                Ok(clip)
            }
            _ => Ok(packet(0)),
        }
    }
}

fn returning_feed(mirrors: &[&str]) -> (Arc<Returning>, Arc<Engine>, String) {
    let feed = Arc::new(Returning {
        primary: Mutex::new(Some("ABCD")),
        start: AtomicU64::new(10),
        during_d: Mutex::default(),
        during_e: Mutex::default(),
    });
    let engine = Engine::new(vec![broadcast(PRIMARY, mirrors)], feed.clone());
    let page = engine.playlist().unwrap();
    engine
        .segment(page.lines().find(|s| s.ends_with(".ts")).unwrap())
        .unwrap();
    let last = page.lines().last().unwrap().to_owned();
    assert!(engine.buffer.cached(&last).is_empty());
    (feed, engine, last)
}

#[test]
fn returning_a_url_cannot_validate_a_download_across_its_absence() {
    for prefetch in [false, true] {
        let (feed, engine, last) = returning_feed(&[]);
        let paused = engine.clone();
        let origin = feed.clone();
        *feed.during_d.lock().unwrap() = Some(Box::new(move || {
            for files in ["ABDE", "ABCD"] {
                *origin.primary.lock().unwrap() = Some(files);
                paused.playlist().unwrap();
            }
        }));
        if prefetch {
            // A prefetch populates the cache without passing through a GET's
            // response check. Wait for this one to complete before the GET.
            let url = engine.state.lock().unwrap().view.as_ref().unwrap().links[&last].clone();
            let stale = engine
                .buffer
                .fetch_clip(&last, &url, SOCKET_TIMEOUT)
                .unwrap();
            assert_eq!(stale.bytes.last(), Some(&12));
        } else if let Ok(bytes) = engine.segment(&last) {
            assert_ne!(bytes.last(), Some(&12), "accepted the intervening clip");
        }
        assert_eq!(engine.segment(&last).unwrap().last(), Some(&13));
    }
}

#[test]
fn a_fresh_recovery_can_use_a_url_restored_during_a_failed_request() {
    let (feed, engine, last) = returning_feed(&[]);
    *feed.primary.lock().unwrap() = Some("ABDE");
    engine.playlist().unwrap();
    let paused = engine.clone();
    let origin = feed.clone();
    *feed.during_e.lock().unwrap() = Some(Box::new(move || {
        *origin.primary.lock().unwrap() = Some("ABCD");
        paused.playlist().unwrap();
        bail!("E failed after D returned")
    }));
    assert_eq!(engine.segment(&last).unwrap().last(), Some(&13));
}

#[test]
fn an_encoding_delivered_across_another_links_return_survives_its_own_move() {
    let (feed, engine, last) = returning_feed(&[]);
    *feed.primary.lock().unwrap() = Some("ABCDF");
    engine.playlist().unwrap();
    assert_eq!(engine.segment(&last).unwrap().last(), Some(&13));
    *feed.primary.lock().unwrap() = Some("ABDEF");
    engine.playlist().unwrap();
    let mut alternate = packet(0);
    *alternate.last_mut().unwrap() = 13;
    alternate[3] ^= 1; // E has a different continuity counter than D.
    let copy = alternate.clone();
    let paused = engine.clone();
    let origin = feed.clone();
    *feed.during_e.lock().unwrap() = Some(Box::new(move || {
        *origin.primary.lock().unwrap() = Some("ABCDF");
        paused.playlist().unwrap();
        Ok(copy)
    }));
    let delivered = engine.segment(&last).unwrap();
    assert_eq!(delivered[3], alternate[3]); // Timestamps can be retimed.
    *feed.primary.lock().unwrap() = Some("ABCEF");
    engine.playlist().unwrap();
    feed.start.store(14, Ordering::Relaxed);
    *feed.primary.lock().unwrap() = Some("FEG");
    engine.playlist().unwrap();
    // Force a retry rather than relying on whether a concurrent refresh
    // kept E in cache. A CDN can still supply the previously delivered E.
    engine.buffer.retain(&[]);
    *feed.during_e.lock().unwrap() = Some(Box::new(move || Ok(alternate)));
    #[cfg(feature = "desktop")]
    let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
    assert_eq!(engine.segment(&last).unwrap(), delivered);
}

#[test]
fn switching_to_a_current_mirror_can_restore_a_displaced_url() {
    let (feed, engine, last) = returning_feed(&[SECONDARY]);
    *feed.primary.lock().unwrap() = Some("ABDE");
    engine.playlist().unwrap();
    *feed.primary.lock().unwrap() = None;
    engine.playlist().unwrap();
    assert_eq!(engine.state.lock().unwrap().peers[0].url, SECONDARY);
    assert_eq!(engine.segment(&last).unwrap().last(), Some(&13));
}

#[test]
fn a_verified_handoff_reuses_a_late_download_for_the_same_clip() {
    let (feed, engine, page, replacement) = verified_handoff("ABC", "ABC");
    let last = page.lines().last().unwrap();
    assert_eq!(engine.segment(last).unwrap().last(), Some(&0));
    feed.deny_c.store(true, Ordering::Relaxed);
    #[cfg(feature = "desktop")]
    let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
    for name in replacement.lines().filter(|s| s.ends_with(".ts")) {
        assert_eq!(engine.segment(name).unwrap().last(), Some(&0), "{name}");
    }
}

#[test]
fn a_verified_handoff_reuses_a_download_from_two_feeds_back() {
    let (feed, engine, original, replacement) = verified_handoff("ABC", "ABX");
    let current = replacement.lines().find(|s| s.ends_with(".ts")).unwrap();
    let clip = engine.segment(current).unwrap();
    // Only the first feed has downloaded C. The second feed uses X there.
    let last = original.lines().last().unwrap();
    assert_eq!(engine.segment(last).unwrap().last(), Some(&0));
    feed.deny_c.store(true, Ordering::Relaxed);
    #[cfg(feature = "desktop")]
    let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
    add_verified_feed(&feed, &engine, THIRD_FEED, 1, &clip);
    // The second playlist fails before C is due. The new feed must be
    // able to validate its first clip without another upstream download.
    *feed.mirror.lock().unwrap() = (10, "");
    let next = engine.playlist().unwrap();
    assert_eq!(engine.status()["activeSource"], 3);
    let name = next.lines().last().unwrap();
    assert_ne!(name, last);
    assert_eq!(engine.segment(name).unwrap().last(), Some(&0));
}

#[test]
fn a_verified_handoff_cannot_use_its_first_download_as_proof() {
    for (primary, cached) in [("ABD", false), ("ABD", true), ("ABDD", false)] {
        let (feed, engine, original) = prepare_handoff(primary, "ABDD");
        let mut clips = original.lines().filter(|line| line.ends_with(".ts"));
        engine.segment(clips.nth(1).unwrap()).unwrap();
        let old = clips.next().unwrap();
        engine.buffer.retain(&[]);
        if cached {
            assert_eq!(engine.read_segment(old, false).unwrap().last(), Some(&0));
        }
        // The switch starts at 12. Only a *new* assignment of D to 13
        // requires proof, and that proof must predate the first download.
        let moved = primary == "ABD";
        *feed.mirror.lock().unwrap() = (if moved { 13 } else { 10 }, "");
        let page = engine.playlist();
        if moved && !cached {
            assert_ne!(
                engine.status()["activeSource"],
                2,
                "D supplied its own proof"
            );
        } else {
            let page = page.unwrap();
            assert_eq!(engine.status()["activeSource"], 2);
            let first = page.lines().find(|s| s.ends_with(".ts")).unwrap();
            assert_eq!(engine.segment(first).unwrap().last(), Some(&0));
        }
    }
}

#[test]
fn a_verified_handoff_records_moves_on_the_incoming_playlist() {
    for cached in [false, true] {
        let (feed, engine, original) = prepare_handoff("ABD", "ABED");
        if cached {
            let last = original.lines().last().unwrap();
            assert_eq!(engine.read_segment(last, false).unwrap().last(), Some(&0));
        }
        // The switch renames position 12 and moves D to 13 in one step.
        let replacement = engine.playlist().unwrap();
        assert_eq!(engine.status()["activeSource"], 2);
        let current = replacement.lines().find(|s| s.ends_with(".ts")).unwrap();
        let clip = engine.segment(current).unwrap();
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
        add_verified_feed(&feed, &engine, THIRD_FEED, 1, &clip);
        *feed.mirror.lock().unwrap() = (13, "");
        let page = engine.playlist();
        if cached {
            let page = page.unwrap();
            assert_eq!(engine.status()["activeSource"], 3);
            let name = page.lines().last().unwrap();
            assert_eq!(engine.segment(name).unwrap().last(), Some(&0));
        } else {
            assert_ne!(
                engine.status()["activeSource"],
                3,
                "accepted D from 13 for 12"
            );
        }
    }
}

fn switch_after_move(
    initial: &'static str,
    moved: &'static str,
    evict: bool,
) -> (Arc<Engine>, Result<String>) {
    let (feed, engine, _, replacement) = verified_handoff(initial, initial);
    let current = replacement.lines().find(|s| s.ends_with(".ts")).unwrap();
    let clip = engine.segment(current).unwrap();
    // A length probe caches position 12 without advancing playback beyond B.
    let next = replacement.lines().last().unwrap();
    assert_eq!(engine.read_segment(next, false).unwrap().last(), Some(&0));
    *feed.mirror.lock().unwrap() = (10, moved);
    engine.playlist().unwrap();
    if evict {
        engine.buffer.retain(&[]);
    }
    #[cfg(feature = "desktop")]
    let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
    add_verified_feed(&feed, &engine, THIRD_FEED, 1, &clip);
    // The third playlist still advertises the old URL at 12. At the
    // origin, C has gone offline and D already serves position 13.
    feed.deny_c.store(true, Ordering::Relaxed);
    *feed.mirror.lock().unwrap() = (13, "");
    let page = engine.playlist();
    (engine, page)
}

#[test]
fn a_verified_handoff_keeps_a_proven_copy_when_the_origin_changes() {
    let (engine, page) = switch_after_move("ABD", "ABED", false);
    let page = page.unwrap();
    assert_eq!(engine.status()["activeSource"], 3);
    let name = page.lines().last().unwrap();
    assert_eq!(engine.segment(name).unwrap().last(), Some(&0));
    // Reusing a trustworthy copy is not proof the URL itself returned.
    engine.buffer.retain(&[]);
    if let Ok(bytes) = engine.segment(name) {
        assert_ne!(bytes.last(), Some(&13), "retried position 12 as 13");
    }
}

#[test]
fn a_verified_handoff_keeps_a_proven_copy_when_the_origin_disappears() {
    let (engine, page) = switch_after_move("ABC", "ABEC", false);
    let page = page.unwrap();
    assert_eq!(engine.status()["activeSource"], 3);
    assert_eq!(
        engine.segment(page.lines().last().unwrap()).unwrap().last(),
        Some(&0)
    );
}

#[test]
fn a_verified_handoff_cannot_substitute_newer_footage_after_eviction() {
    let (engine, _) = switch_after_move("ABD", "ABED", true);
    assert_ne!(engine.status()["activeSource"], 3);
}

fn check_handoff_rescue(discover: bool) {
    let (feed, engine, page, replacement) = verified_handoff("ABC", "ABX");
    let original = page.lines().last().unwrap();
    let matched = replacement.lines().last().unwrap();
    assert_eq!(engine.segment(original).unwrap().last(), Some(&0));
    feed.deny_c.store(true, Ordering::Relaxed);
    // Only the original name has C. X fails; the replacement either
    // knows about C at request time or discovers it on the next mirror.
    if discover {
        feed.offline.store(false, Ordering::Relaxed);
        engine.state.lock().unwrap().peers[1].backups =
            broadcast(SECONDARY, &[PRIMARY]).backups.into();
    } else {
        let mut s = engine.state.lock().unwrap();
        let url = s.retired[original].0.clone();
        s.fallback_links.insert(matched.into(), vec![url]);
    }
    #[cfg(feature = "desktop")]
    assert_eq!(engine.segment_head(matched).unwrap().last(), Some(&0));
    assert_eq!(engine.segment(matched).unwrap().last(), Some(&0));
}

#[test]
fn a_verified_handoff_can_recover_a_cached_clip_on_a_discovered_mirror() {
    check_handoff_rescue(true);
}

#[test]
fn a_verified_handoff_can_recover_a_cached_clip_on_a_planned_backup() {
    check_handoff_rescue(false);
}

#[test]
fn a_verified_handoff_keeps_the_cached_clip_under_both_names_when_its_url_moves() {
    for download_original in [true, false] {
        let (feed, engine, page, replacement) = verified_handoff("ABC", "ABC");
        let original = page.lines().last().unwrap();
        let matched = replacement.lines().last().unwrap();
        let (download, retry) = if download_original {
            (original, matched)
        } else {
            (matched, original)
        };
        assert_eq!(engine.segment(download).unwrap().last(), Some(&0));
        // C used to be 12. Only one name has a copy when C becomes 13.
        *feed.mirror.lock().unwrap() = (13, "CFG");
        let next = engine.playlist().unwrap();
        assert!(!next.contains(matched));
        feed.deny_c.store(true, Ordering::Relaxed);
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
        #[cfg(feature = "desktop")]
        assert_eq!(engine.segment_head(retry).unwrap().last(), Some(&0));
        for name in [retry, download] {
            assert_eq!(engine.segment(name).unwrap().last(), Some(&0), "{name}");
        }
    }
}

#[test]
fn a_verified_handoff_restores_a_returned_url_for_both_names() {
    for original_first in [false, true] {
        let (feed, engine, page, replacement) = verified_handoff("ABC", "ABC");
        let original = page.lines().last().unwrap();
        let matched = replacement.lines().last().unwrap();
        // C moves to 11 and back to 12 before either name downloads it.
        for files in ["ACD", "ABC"] {
            *feed.mirror.lock().unwrap() = (10, files);
            assert_eq!(engine.playlist().unwrap(), replacement);
        }
        let (first, second) = if original_first {
            (original, matched)
        } else {
            (matched, original)
        };
        assert_eq!(engine.segment(first).unwrap().last(), Some(&0));
        feed.deny_c.store(true, Ordering::Relaxed);
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
        #[cfg(feature = "desktop")]
        assert_eq!(engine.segment_head(second).unwrap().last(), Some(&0));
        assert_eq!(engine.segment(second).unwrap().last(), Some(&0));
    }
}

#[test]
fn a_verified_handoff_keeps_only_the_unchanged_urls_of_the_previous_playlist() {
    for (initial, refreshed) in [
        ("ABC", None),
        ("ACD", None),
        ("ABD", Some("ABC")),
        ("ABD", Some("ACD")),
    ] {
        let (feed, engine, page, replacement) = verified_handoff("ABC", initial);
        let last = page.lines().last().unwrap();
        // A verified position can also get its old URL back on a later
        // reload, including after a transfer to a new worker.
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
        if let Some(page) = refreshed {
            *feed.mirror.lock().unwrap() = (10, page);
            assert_eq!(engine.playlist().unwrap(), replacement);
            let s = engine.state.lock().unwrap();
            let view = s.view.as_ref().unwrap();
            assert!(
                view.links[replacement.lines().last().unwrap()]
                    .ends_with(&format!("/{}.ts", page.chars().last().unwrap()))
            );
        }
        let current = refreshed.unwrap_or(initial);
        assert_eq!(
            engine.segment(last).is_ok(),
            current == "ABC",
            "{initial} to {current}"
        );
        for name in replacement.lines().filter(|line| line.ends_with(".ts")) {
            engine.segment(name).unwrap();
        }
    }
}

// A and R can each move from position zero to the live edge. The
// mirrors keep their original page after the primary has advanced.
struct RetryLinks(Mutex<(u64, &'static str)>);

impl Loader for RetryLinks {
    fn resolve(&self, backup: &provider::Backup) -> Option<provider::PlaylistUrl> {
        Some(backup.name.clone().into())
    }

    fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
        let (base, files) = *self.0.lock().unwrap();
        match url {
            PRIMARY => return Ok(link_page(base, files)),
            SECONDARY => return Ok(link_page(0, "ABC")),
            REMUX_MIRROR => return Ok(link_page(0, "RBC")),
            _ if url.ends_with("/X.ts") => bail!("signature expired"),
            _ if url.ends_with("/A.ts") && !files.contains('A') => bail!("gone"),
            _ => {}
        }
        let mut data = packet(0);
        if url.ends_with("/R.ts") {
            data[3] += 1;
        }
        if (files == "XBCA" && url.ends_with("/A.ts")) || (files == "BCR" && url.ends_with("/R.ts"))
        {
            *data.last_mut().unwrap() = 3;
        }
        Ok(data)
    }
}

#[test]
fn stale_mirror_cannot_reclaim_a_link_after_separate_signature_and_playlist_changes() {
    let feed = Arc::new(RetryLinks(Mutex::new((0, "ABC"))));
    let engine = Engine::new(
        vec![broadcast(PRIMARY, &[SECONDARY, REMUX_MIRROR])],
        feed.clone(),
    );
    let page = engine.playlist().unwrap();
    let mut clips = page.lines().filter(|s| s.ends_with(".ts"));
    let old = clips.next().unwrap();
    assert_eq!(engine.segment(old).unwrap().last(), Some(&0));
    engine.segment(clips.next().unwrap()).unwrap();
    *feed.0.lock().unwrap() = (0, "XBC");
    assert_eq!(engine.playlist().unwrap(), page);
    assert!(engine.buffer.cached(old).is_empty());
    #[cfg(feature = "desktop")]
    let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
    *feed.0.lock().unwrap() = (0, "XBCA");
    let next = engine.playlist().unwrap();
    assert!(next.starts_with(&page));
    let live = next.lines().last().unwrap();
    assert_ne!(live, page.lines().last().unwrap());
    assert_eq!(engine.segment(old).unwrap().last(), Some(&0));
    assert_eq!(engine.segment(live).unwrap().last(), Some(&3));
}

#[test]
fn a_delivered_remux_stays_playable_when_its_url_is_reused() {
    check_cached_remux(true);
}

#[test]
fn a_cached_head_remux_stays_playable_when_its_url_is_reused() {
    check_cached_remux(false);
}

fn check_cached_remux(deliver: bool) {
    let feed = Arc::new(RetryLinks(Mutex::new((0, "ABC"))));
    let engine = Engine::new(vec![broadcast(PRIMARY, &[REMUX_MIRROR])], feed.clone());
    let page = engine.playlist().unwrap();
    let mut clips = page.lines().filter(|s| s.ends_with(".ts"));
    let old = clips.next().unwrap();
    let original = engine.segment(old).unwrap();
    for clip in clips {
        engine.segment(clip).unwrap();
    }
    assert!(engine.buffer.cached(old).is_empty());
    *feed.0.lock().unwrap() = (0, "XBC");
    let cursor = engine.state.lock().unwrap().cursor();
    let remux = engine.read_segment(old, deliver).unwrap();
    if !deliver {
        assert_eq!(engine.state.lock().unwrap().cursor(), cursor);
        assert!(
            engine
                .buffer
                .cached(old)
                .iter()
                .any(|clip| clip.bytes == remux)
        );
    }
    assert_ne!(remux[3], original[3]);
    assert_eq!(&remux[4..], &original[4..]);
    *feed.0.lock().unwrap() = (1, "BCR");
    let next = engine.playlist().unwrap();
    assert!(!next.lines().any(|line| line == old));
    #[cfg(feature = "desktop")]
    let engine = Engine::restore(&engine.checkpoint().unwrap(), feed).unwrap();
    assert_eq!(engine.segment(old).unwrap(), remux);
    assert_eq!(
        engine.segment(next.lines().last().unwrap()).unwrap().last(),
        Some(&3)
    );
}

#[test]
fn a_recycled_primary_does_not_require_a_byte_identical_mirror() {
    for expired in [false, true] {
        let feed = Arc::new(Rotating::default());
        let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
        let page = engine.playlist().unwrap();
        let old = page.lines().find(|s| s.ends_with(".ts")).unwrap();
        let original = engine.segment(old).unwrap();
        engine.buffer.retain(&[]);
        remember_link(
            &mut engine.state.lock().unwrap().fallback_links,
            old,
            PRIMARY.replace("list.m3u8", "remux.ts"),
        );
        let paused = engine.clone();
        let name = old.to_owned();
        let rotating = feed.clone();
        *feed.before_a.lock().unwrap() = Some(Box::new(move || {
            rotating.sequence.store(1, Ordering::Relaxed);
            paused.playlist().unwrap();
            if expired {
                let mut s = paused.state.lock().unwrap();
                s.retired.get_mut(&name).unwrap().1 = Instant::now();
                s.prune(&paused.buffer);
            }
        }));
        let retry = engine.segment(old).unwrap();
        assert_ne!(retry[3], original[3]);
        assert_eq!(&retry[4..], &original[4..]);
    }
}

#[test]
fn a_signed_url_refresh_does_not_reject_an_expiring_first_read() {
    let feed = Arc::new(Rotating::default());
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
    let page = engine.playlist().unwrap();
    let old = page
        .lines()
        .find(|s| s.ends_with(".ts"))
        .unwrap()
        .to_owned();
    engine.buffer.retain(&[]);
    let paused = engine.clone();
    let name = old.to_owned();
    let rotating = feed.clone();
    *feed.before_a.lock().unwrap() = Some(Box::new(move || {
        rotating.renewed.store(true, Ordering::Relaxed);
        assert_eq!(paused.playlist().unwrap(), page);
        rotating.sequence.store(3, Ordering::Relaxed);
        paused.playlist().unwrap();
        let mut s = paused.state.lock().unwrap();
        let (url, expires) = s.retired.get_mut(&name).unwrap();
        assert!(url.ends_with("a.ts?sig=new"));
        *expires = Instant::now();
        s.prune(&paused.buffer);
    }));
    assert!(engine.segment(&old).is_ok());
}

#[test]
fn a_withheld_successor_already_owns_its_recycled_url() {
    let feed = Arc::new(Rotating::default());
    let engine = Engine::new(
        vec![broadcast(PRIMARY, &[]), broadcast(SECONDARY, &[])],
        feed.clone(),
    );
    let page = engine.playlist().unwrap();
    let old = page.lines().find(|s| s.ends_with(".ts")).unwrap();
    engine.segment(page.lines().last().unwrap()).unwrap();
    engine.buffer.retain(&[]);
    feed.sequence.store(1, Ordering::Relaxed);
    feed.not_ready.store(true, Ordering::Relaxed);
    assert_eq!(engine.playlist().unwrap(), page);
    feed.not_ready.store(false, Ordering::Relaxed);
    assert!(
        engine.segment(old).is_err(),
        "served the withheld successor as the old clip"
    );
    let fresh = engine.playlist().unwrap();
    assert_ne!(fresh, page);
    assert_eq!(
        engine
            .segment(fresh.lines().last().unwrap())
            .unwrap()
            .last(),
        Some(&1)
    );
}

#[test]
fn a_new_fallback_alone_can_reassign_a_retired_url() {
    let feed = Arc::new(Rotating::default());
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
    let page = engine.playlist().unwrap();
    let old = page.lines().find(|s| s.ends_with(".ts")).unwrap();
    engine.segment(old).unwrap();
    engine.buffer.retain(&[]);
    feed.sequence.store(3, Ordering::Relaxed);
    let next = engine.playlist().unwrap();
    let current = next.lines().last().unwrap();
    {
        let mut s = engine.state.lock().unwrap();
        let url = PRIMARY.replace("list.m3u8", "a.ts");
        s.observe_links(&engine.buffer, [(&current.to_owned(), &url)], false);
        remember_link(&mut s.fallback_links, current, url);
    }
    assert!(engine.segment(old).is_err());
}

#[test]
fn a_listed_read_checks_each_mirror_if_its_url_is_reused_during_download() {
    for (expired, mirror) in [(true, false), (true, true), (false, true)] {
        let feed = Arc::new(Rotating::default());
        let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
        let page = engine.playlist().unwrap();
        let old = page.lines().find(|s| s.ends_with(".ts")).unwrap();
        engine.buffer.retain(&[]);
        if mirror {
            remember_link(
                &mut engine.state.lock().unwrap().fallback_links,
                old,
                PRIMARY.replace("list.m3u8", "original.ts"),
            );
        }
        let paused = engine.clone();
        let name = old.to_owned();
        let rotating = feed.clone();
        *feed.before_a.lock().unwrap() = Some(Box::new(move || {
            if expired {
                rotating
                    .sequence
                    .store(if mirror { 1 } else { 3 }, Ordering::Relaxed);
                paused.playlist().unwrap();
                let mut s = paused.state.lock().unwrap();
                s.retired.get_mut(&name).unwrap().1 = Instant::now();
                s.prune(&paused.buffer);
            }
            rotating
                .sequence
                .store(if expired { 6 } else { 1 }, Ordering::Relaxed);
            paused.playlist().unwrap();
            assert!(
                paused
                    .state
                    .lock()
                    .unwrap()
                    .view
                    .as_ref()
                    .unwrap()
                    .links
                    .values()
                    .any(|u| u.ends_with("/a.ts"))
            );
        }));
        let result = engine.segment(old);
        if !mirror {
            assert!(result.is_err(), "unverified recycled download");
        } else {
            assert_eq!(result.unwrap().last(), Some(&0));
        }
    }
}

#[test]
fn a_reassigned_clip_can_use_its_cached_verified_standby() {
    let feed = Arc::new(Rotating::default());
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
    let page = engine.playlist().unwrap();
    let old = page.lines().last().unwrap();
    // A verified standby is cached under this name but is not a mirror
    // URL: its old alignment cannot authorize another network fetch.
    let standby = SECONDARY.replace("list.m3u8", "c.ts");
    engine
        .buffer
        .fetch_clip(old, &standby, SOCKET_TIMEOUT)
        .unwrap();
    feed.sequence.store(3, Ordering::Relaxed);
    engine.playlist().unwrap();
    #[cfg(feature = "desktop")]
    let engine = Engine::restore(&engine.checkpoint().unwrap(), feed).unwrap();
    assert_eq!(engine.segment(old).unwrap().last(), Some(&0));
}

#[test]
fn a_reassigned_first_read_needs_a_trusted_copy() {
    for cached in [false, true] {
        let feed = Arc::new(Rotating::default());
        let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
        let page = engine.playlist().unwrap();
        let old = page.lines().last().unwrap();
        if cached {
            assert_eq!(engine.read_segment(old, false).unwrap().last(), Some(&0));
        }
        feed.sequence.store(3, Ordering::Relaxed);
        engine.playlist().unwrap();
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
        for deliver in [false, true] {
            let attempt = engine.read_segment(old, deliver);
            if cached {
                assert_eq!(attempt.unwrap().last(), Some(&0));
            } else {
                assert!(attempt.is_err(), "served unverified footage");
            }
        }
    }
}

#[test]
fn moving_a_url_again_cannot_validate_a_late_download() {
    let feed = Arc::new(Rotating::default());
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
    let page = engine.playlist().unwrap();
    let old = page.lines().last().unwrap();
    let url = engine.state.lock().unwrap().view.as_ref().unwrap().links[old].clone();
    feed.sequence.store(3, Ordering::Relaxed);
    engine.playlist().unwrap();
    let late = engine.buffer.fetch_clip(old, &url, SOCKET_TIMEOUT).unwrap();
    assert_eq!(late.bytes.last(), Some(&3));
    feed.sequence.store(4, Ordering::Relaxed);
    engine.playlist().unwrap();
    assert!(engine.segment(old).is_err());
}

#[test]
fn reassigned_mirrors_cannot_replace_earlier_footage_or_hide_good_copies() {
    for fallback_reused in [false, true] {
        let feed = Arc::new(Rotating::default());
        let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
        let page = engine.playlist().unwrap();
        let old = page.lines().last().unwrap();
        engine.segment(old).unwrap();
        engine.buffer.retain(&[]);
        // Mirror discovery has left two copies of the same position.
        let other = PRIMARY.replace(
            "list.m3u8",
            if fallback_reused {
                "missing.ts"
            } else {
                "original.ts"
            },
        );
        {
            let mut s = engine.state.lock().unwrap();
            let primary = s.view.as_mut().unwrap().links.get_mut(old).unwrap();
            let fallback = if fallback_reused {
                std::mem::replace(primary, other)
            } else {
                other
            };
            remember_link(&mut s.fallback_links, old, fallback);
        }
        feed.sequence.store(3, Ordering::Relaxed);
        engine.playlist().unwrap();
        for deliver in [false, true] {
            let attempt = engine.read_segment(old, deliver);
            if fallback_reused {
                assert!(attempt.is_err(), "used reassigned fallback");
            } else {
                assert_eq!(attempt.unwrap().last(), Some(&0));
            }
        }
    }
}

#[cfg(feature = "desktop")]
#[test]
fn ambiguous_legacy_download_blocks_transfer() {
    let feed = Arc::new(Rotating::default());
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
    let page = engine.playlist().unwrap();
    engine.segment(page.lines().last().unwrap()).unwrap();
    feed.sequence.store(3, Ordering::Relaxed);
    engine.playlist().unwrap();
    let data = engine.checkpoint().unwrap();
    let line = data.iter().position(|b| *b == b'\n').unwrap();
    let mut header: Value = serde_json::from_slice(&data[..line]).unwrap();
    let url = PRIMARY.replace("list.m3u8", "c.ts");
    let clip = header["cache"]
        .as_object()
        .unwrap()
        .values()
        .find(|c| c["url"] == url)
        .unwrap()
        .clone();
    header["schema"] = json!(2);
    header["cache"] = json!({url: clip});
    for key in ["reassigned", "served"] {
        header["state"].as_object_mut().unwrap().remove(key);
    }
    let mut legacy = serde_json::to_vec(&header).unwrap();
    legacy.extend_from_slice(&data[line..]);
    assert!(Engine::restore(&legacy, feed).is_err());
}

#[test]
fn checking_a_length_does_not_choose_the_bytes_for_a_later_retry() {
    let feed = Arc::new(Rotating::default());
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
    let page = engine.playlist().unwrap();
    let old = page.lines().last().unwrap();
    // A temporary copy was available to HEAD. GET uses a different copy.
    feed.sequence.store(1, Ordering::Relaxed);
    assert_eq!(engine.read_segment(old, false).unwrap().last(), Some(&1));
    engine.buffer.retain(&[]);
    feed.sequence.store(0, Ordering::Relaxed);
    assert_eq!(engine.segment(old).unwrap().last(), Some(&0));
    feed.sequence.store(3, Ordering::Relaxed);
    engine.playlist().unwrap();
    assert_eq!(engine.segment(old).unwrap().last(), Some(&0));
}

#[test]
fn delayed_retry_cannot_change_bytes_if_pruning_precedes_reassignment() {
    let feed = Arc::new(Rotating::default());
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
    let page = engine.playlist().unwrap();
    let old = page.lines().find(|s| s.ends_with(".ts")).unwrap();
    engine.segment(old).unwrap();
    engine.buffer.retain(&[]);
    let paused = engine.clone();
    let name = old.to_owned();
    let rotating = feed.clone();
    *feed.before_a.lock().unwrap() = Some(Box::new(move || {
        // Slide the clip off the page first. Only a subsequent reload
        // after expiry reassigns a.ts to a different playback position.
        rotating.sequence.store(3, Ordering::Relaxed);
        paused.playlist().unwrap();
        let mut s = paused.state.lock().unwrap();
        s.retired.get_mut(&name).unwrap().1 = Instant::now();
        s.prune(&paused.buffer);
        drop(s);
        rotating.sequence.store(6, Ordering::Relaxed);
        paused.playlist().unwrap();
    }));
    assert!(engine.segment(old).is_err());
}

#[test]
fn a_retry_spanning_reassignment_and_pruning_still_checks_the_original_bytes() {
    for deliver in [false, true] {
        let feed = Arc::new(Rotating::default());
        let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
        let page = engine.playlist().unwrap();
        let old = page.lines().find(|s| s.ends_with(".ts")).unwrap();
        engine.segment(old).unwrap();
        engine.buffer.retain(&[]);
        let paused = engine.clone();
        let name = old.to_owned();
        let rotating = feed.clone();
        *feed.before_a.lock().unwrap() = Some(Box::new(move || {
            rotating.sequence.store(1, Ordering::Relaxed);
            paused.playlist().unwrap();
            let mut s = paused.state.lock().unwrap();
            s.retired.get_mut(&name).unwrap().1 = Instant::now();
            s.prune(&paused.buffer);
        }));
        assert!(engine.read_segment(old, deliver).is_err());
        assert!(engine.state.lock().unwrap().readers.is_empty());
    }
}

#[test]
fn numbered_reuse_preserves_the_old_clip_across_publication_and_idle_expiry() {
    // In playback order the original a.ts has left the media cache before
    // the upstream URL is reassigned. Never pass off new bytes as a retry.
    let feed = Arc::new(Rotating::default());
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
    let page = engine.playlist().unwrap();
    let names = page.lines().filter(|s| s.ends_with(".ts"));
    let old = names.clone().next().unwrap();
    for name in names {
        assert_eq!(engine.segment(name).unwrap().last(), Some(&0));
    }
    for shift in [1, 2] {
        feed.sequence.store(shift, Ordering::Relaxed);
        engine.playlist().unwrap();
    }
    #[cfg(feature = "desktop")]
    let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
    for deliver in [false, true] {
        if let Ok(bytes) = engine.read_segment(old, deliver) {
            assert_eq!(bytes.last(), Some(&0));
        }
    }
    feed.sequence.store(0, Ordering::Relaxed);
    assert_eq!(engine.segment(old).unwrap().last(), Some(&0));

    for shift in [1, 2, 3] {
        let feed = Arc::new(Rotating::default());
        let engine = Engine::new(vec![broadcast(PRIMARY, &[])], feed.clone());
        let page = engine.playlist().unwrap();
        let names: Vec<_> = page.lines().filter(|s| s.ends_with(".ts")).collect();
        let old = if shift != 3 {
            engine.segment(names[shift as usize]).unwrap();
            names[0]
        } else {
            names[2]
        };
        assert_eq!(engine.segment(old).unwrap().last(), Some(&0));
        if shift == 2 {
            // The intermediate page reuses a.ts and the next removes it.
            feed.sequence.store(1, Ordering::Relaxed);
            engine.playlist().unwrap();
        }
        feed.sequence.store(shift, Ordering::Relaxed);
        let next = engine.playlist().unwrap();
        assert!(!next.lines().any(|line| line == old));
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), feed.clone()).unwrap();
        if shift == 3 {
            // The playback cursor expires after the window, but the old link
            // remains valid for the window plus its own duration.
            let mut s = engine.state.lock().unwrap();
            s.last_access = Some(Instant::now() - interval(s.session_duration().unwrap()));
            drop(s);
            engine.expire();
            assert!(engine.active());
        }
        assert_eq!(
            engine.segment(old).unwrap().last(),
            Some(&0),
            "shift {shift}"
        );
    }
}

#[test]
fn a_reused_url_after_retirement_cannot_return_a_previous_broadcast() {
    #[derive(Default)]
    struct Paused(AtomicU64, AtomicU64);
    impl Loader for Paused {
        fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
            let start = self.0.load(Ordering::Relaxed);
            if url.ends_with(".ts") {
                let mut data = packet(0);
                if url.ends_with("/c.ts") {
                    self.1.fetch_add(1, Ordering::Relaxed);
                    *data.last_mut().unwrap() = start as u8;
                }
                return Ok(data);
            }
            let files = match start {
                0 => "abc",
                12 => "def",
                _ => "cgh",
            };
            let mut body = format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:4\n\
                #EXT-X-PROGRAM-DATE-TIME:2026-12-26T12:00:{start:02}Z\n"
            );
            for file in files.chars() {
                body += &format!("#EXTINF:4,\n{file}.ts\n");
            }
            Ok(body.into_bytes())
        }
    }
    for expire_first in [true, false] {
        let source = Arc::new(Paused::default());
        let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
        let page = engine.playlist().unwrap();
        let old = page.lines().last().unwrap();
        assert_eq!(engine.segment(old).unwrap().last(), Some(&0));
        source.0.store(12, Ordering::Relaxed);
        engine.playlist().unwrap();
        assert_eq!(engine.segment(old).unwrap().last(), Some(&0));
        let expire = |engine: &Engine| {
            engine.state.lock().unwrap().retired.get_mut(old).unwrap().1 = Instant::now();
        };
        if expire_first {
            expire(&engine);
        }
        source.0.store(36, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        let new = page.lines().find(|s| s.ends_with(".ts")).unwrap();
        assert_ne!(old, new);
        if !expire_first {
            // Both positions remain readable, including across a worker transfer.
            assert_eq!(engine.read_segment(new, false).unwrap().last(), Some(&36));
            assert_eq!(engine.segment(old).unwrap().last(), Some(&0));
        }
        #[cfg(feature = "desktop")]
        let engine = {
            let data = engine.checkpoint().unwrap();
            if !expire_first {
                let line = data.iter().position(|b| *b == b'\n').unwrap();
                let header: Value = serde_json::from_slice(&data[..line]).unwrap();
                // A URL-only worker must reject this transfer, not replay the new clip.
                assert_eq!(header["schema"], 3);
            }
            Engine::restore(&data, source.clone()).unwrap()
        };
        assert_eq!(engine.segment(new).unwrap().last(), Some(&36));
        if !expire_first {
            let next = page.lines().filter(|s| s.ends_with(".ts")).nth(1).unwrap();
            engine.segment(next).unwrap();
            assert_eq!(engine.segment(old).unwrap().last(), Some(&0));
            expire(&engine);
        }
        assert!(engine.segment(old).is_err());
        assert_eq!(engine.segment(new).unwrap().last(), Some(&36));
        assert_eq!(source.1.load(Ordering::Relaxed), 2);
    }
}

#[test]
fn a_retired_read_keeps_its_clock_through_concurrent_pruning() {
    for (delivered, retired_at_start) in
        [(true, false), (false, false), (false, true), (true, true)]
    {
        let (feeds, e) = playing_with_verified_peer(101);
        feeds.reset_at.store(101, Ordering::Relaxed);
        feeds.fail.store(true, Ordering::Relaxed);
        let page = e.playlist().unwrap();
        let name = page.lines().last().unwrap();
        if delivered {
            e.segment(name).unwrap();
        }
        feeds.backup.store(116, Ordering::Relaxed);
        if retired_at_start {
            e.playlist().unwrap();
        }
        e.buffer.retain(&[]);
        let engine = e.clone();
        let retired = name.to_owned();
        *feeds.on_backup_clip.lock().unwrap() = Some(Box::new(move || {
            if !retired_at_start {
                engine.playlist().unwrap();
            }
            let mut s = engine.state.lock().unwrap();
            s.retired.get_mut(&retired).unwrap().1 = Instant::now();
            s.prune(&engine.buffer);
        }));
        let bytes = e.segment(name).unwrap();
        assert_eq!(
            timing::first_video(&bytes),
            Some(101 * TICKS),
            "delivered={delivered}, retired_at_start={retired_at_start}"
        );
        assert!(e.segment(name).is_err());
        let s = e.state.lock().unwrap();
        assert!(s.readers.is_empty());
        assert!(!s.shifts.contains_key(name));
        assert!(!s.pending_pts.contains_key(name));
    }
}

#[test]
fn a_slide_before_delivery_keeps_distinct_timestamps_across_the_boundary() {
    for (cut, edge) in [(true, 101), (true, 102), (false, 101), (false, 102)] {
        let (feeds, engine) = if cut {
            playing_with_verified_peer(edge)
        } else {
            playing_with(&[PRIMARY])
        };
        if cut {
            feeds.ended.store(true, Ordering::Relaxed);
        } else {
            feeds.reset_at.store(101, Ordering::Relaxed);
            feeds.edge.store(edge, Ordering::Relaxed);
        }
        let page = engine.playlist().unwrap();
        let late = page
            .lines()
            .rev()
            .filter(|l| l.ends_with(".ts"))
            .nth((edge - 101) as usize)
            .unwrap();
        // Slide the first unplayed clip out. The new window starts at 102.
        feeds.backup.store(116, Ordering::Relaxed);
        feeds.edge.store(118, Ordering::Relaxed);
        let next = engine.playlist().unwrap();
        let first = next.lines().find(|l| l.ends_with(".ts")).unwrap();
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), feeds).unwrap();
        for (name, n) in [(first, 102), (late, 101)].repeat(2) {
            let clip = engine.segment(name).unwrap();
            assert_eq!(
                timing::first_video(&clip),
                Some(n * TICKS),
                "cut={cut} edge={edge}"
            );
        }
    }
}

#[test]
fn a_slide_preserves_the_clock_only_for_a_known_successor() {
    for (edge, expected) in [(117, 101), (118, 1)] {
        let (feeds, engine) = playing_with(&[PRIMARY]);
        feeds.reset_at.store(101, Ordering::Relaxed);
        feeds.edge.store(edge, Ordering::Relaxed);
        // A second reload can arrive before the next segment is requested.
        engine.playlist().unwrap();
        let page = engine.playlist().unwrap();
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), feeds).unwrap();
        let first = page.lines().find(|line| line.ends_with(".ts")).unwrap();
        let clip = engine.segment(first).unwrap();
        assert_eq!(timing::first_video(&clip), Some(expected * TICKS));
    }
}

#[test]
fn a_cut_after_a_slide_keeps_the_first_unplayed_clip() {
    let (feeds, engine) = playing();
    feeds.edge.store(117, Ordering::Relaxed);
    feeds.backup.store(115, Ordering::Relaxed);
    engine.playlist().unwrap();
    feeds.fail.store(true, Ordering::Relaxed);
    late(&engine, 0.0);
    let page = engine.playlist().unwrap();
    let first = page.lines().find(|line| line.ends_with(".ts")).unwrap();
    let s = engine.state.lock().unwrap();
    assert_eq!(s.active, Some(1));
    assert!(s.view.as_ref().unwrap().links[first].ends_with("/b/101.ts"));
}

#[test]
fn frozen_playlist_uses_an_advancing_mirror_when_no_alternate_can_take_over() {
    for edge in [101, 115] {
        let (feeds, engine) = playing_with_mirror();
        feeds.reset_at.store(101, Ordering::Relaxed);
        feeds.backup.store(edge, Ordering::Relaxed);
        late(&engine, 0.0);
        engine.playlist().unwrap();
        let next = {
            let state = engine.state.lock().unwrap();
            assert_eq!(state.peers[0].url, SECONDARY);
            state
                .view
                .as_ref()
                .unwrap()
                .window
                .segments
                .iter()
                .find(|s| s.sequence == Some(101))
                .unwrap()
                .name
                .clone()
        };
        let clip = engine.segment(&next).unwrap();
        assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
    }
}

#[test]
fn a_frozen_trimmed_cut_can_use_an_advancing_mirror() {
    let (feeds, e) = playing_with(&[PRIMARY]);
    {
        let mut s = e.state.lock().unwrap();
        let raw = s.peers[0].raw.as_ref().unwrap();
        let mut switch =
            Switch::new(Some(&raw.window), &raw.window, Some(raw.edge()), false).unwrap();
        switch.trim_start(1.0).unwrap();
        s.splice = Some(switch);
        s.last.clear();
        s.awaiting_cut = true;
        s.peers[0].backups = broadcast(PRIMARY, &[SECONDARY]).backups.into();
    }
    let cut = e.playlist().unwrap();
    let name = cut.lines().last().unwrap();
    {
        let mut s = e.state.lock().unwrap();
        let url = s.view.as_ref().unwrap().links[name].clone();
        s.edits.insert(
            name.into(),
            Clip {
                url,
                bytes: packet(100 * TICKS + timing::HZ).into(),
                elapsed: 0.0,
            },
        );
    }
    e.segment(name).unwrap();
    feeds.backup.store(101, Ordering::Relaxed);
    late(&e, 0.0);
    let page = e.playlist().unwrap();
    assert_eq!(e.state.lock().unwrap().peers[0].url, SECONDARY);
    assert_eq!(page.lines().find(|l| l.ends_with(".ts")), Some(name));
    assert_ne!(page.lines().last(), Some(name));
}

#[test]
fn a_broken_startup_mirror_leaves_the_original_available_for_retry() {
    let loader = Arc::new(Mirrors {
        offline: true.into(),
        wait_for_probe: None,
    });
    let engine = Engine::new(
        vec![broadcast(
            PRIMARY,
            &["https://hs.embedse.com/broken/list.m3u8"],
        )],
        loader.clone(),
    );
    assert!(engine.playlist().is_err());
    loader.offline.store(false, Ordering::Relaxed);
    engine.playlist().unwrap();
    assert_eq!(engine.state.lock().unwrap().peers[0].url, PRIMARY);
}

#[test]
fn a_mirror_with_missing_media_cannot_replace_the_working_playlist() {
    for reload in [false, true] {
        let loader = Arc::new(Mirrors {
            offline: false.into(),
            wait_for_probe: None,
        });
        let engine = Engine::new(
            vec![broadcast(
                PRIMARY,
                &["https://hs.embedse.com/broken/list.m3u8"],
            )],
            loader.clone(),
        );
        let page = engine.playlist().unwrap();
        let second = page
            .lines()
            .filter(|line| line.ends_with(".ts"))
            .nth(1)
            .unwrap();
        loader.offline.store(true, Ordering::Relaxed);
        engine.buffer.retain(&[]);
        if reload {
            let _ = engine.playlist();
        } else {
            assert!(engine.segment(second).is_err());
        }
        loader.offline.store(false, Ordering::Relaxed);
        engine.segment(second).unwrap();
        assert_eq!(engine.state.lock().unwrap().peers[0].url, PRIMARY);
    }
}

#[test]
fn mirror_recovery_preserves_published_links_and_skips_regressions() {
    let loader = Arc::new(Mirrors {
        offline: false.into(),
        wait_for_probe: None,
    });
    let stale = "https://hs.embedse.com/stale/list.m3u8";
    for refresh in [true, false] {
        loader.offline.store(false, Ordering::Relaxed);
        let engine = Engine::new(
            vec![broadcast(PRIMARY, &[stale, SECONDARY])],
            loader.clone(),
        );
        let page = engine.playlist().unwrap();
        loader.offline.store(true, Ordering::Relaxed);
        let names: Vec<_> = page.lines().filter(|line| line.ends_with(".ts")).collect();
        if refresh {
            let updated = engine.playlist().unwrap();
            assert!(
                updated
                    .lines()
                    .filter(|line| line.ends_with(".ts"))
                    .eq(names.iter().copied())
            );
        }
        for index in [1, 1, 2] {
            assert_eq!(
                timing::first_video(&engine.segment(names[index]).unwrap()),
                Some(if index == 1 {
                    TICKS
                } else {
                    TICKS + timing::HZ
                })
            );
        }
        // A second reader saw the original URL before the first reader took
        // the reload lock. It needs no additional entry in the backup queue.
        if !refresh {
            let item = engine
                .state
                .lock()
                .unwrap()
                .view
                .as_ref()
                .unwrap()
                .window
                .get(names[2])
                .unwrap()
                .clone();
            let clip = engine
                .recover_segment(
                    0,
                    &item,
                    "https://hs.embedse.com/a/3.ts",
                    SOCKET_TIMEOUT,
                    true,
                )
                .unwrap();
            assert_eq!(clip.url, "https://hs.embedse.com/b/3.ts");
        }
        assert_eq!(engine.status()["playlistRegressions"], 1);
        assert_eq!(engine.status()["lastSequence"], 12);
    }
}

fn late(engine: &Engine, remaining: f64) {
    let mut s = engine.state.lock().unwrap();
    s.peers[0].advanced = Some(Instant::now() - interval(TARGET * 1.5));
    s.play_until = Some(Instant::now() + interval(remaining));
}
#[test]
fn unmodified_segments_share_storage_and_retiming_preserves_the_original() {
    let data = Bytes::from(packet(TICKS));
    assert_eq!(shifted(&data, 0).0.as_ptr(), data.as_ptr());
    let (adjusted, shift) = shifted(&data, TICKS);
    assert_eq!(shift, TICKS);
    assert_eq!(timing::first_video(&adjusted), Some(2 * TICKS));
    assert_eq!(timing::first_video(&data), Some(TICKS));
}

#[cfg(feature = "desktop")]
#[test]
fn a_verified_standby_download_survives_switch_and_legacy_transfer() {
    for transfer in [true, false] {
        let (feeds, engine) = playing_with_verified_peer(102);
        feeds.edge.store(101, Ordering::Relaxed);
        feeds.missing_clip.store(true, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        engine.segment(page.lines().last().unwrap()).unwrap();
        assert_eq!(engine.state.lock().unwrap().preferred, Some(1));
        // Advertise 102 only once it can be prefetched successfully.
        feeds.missing_clip.store(false, Ordering::Relaxed);
        feeds.edge.store(102, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        let next = page.lines().last().unwrap();
        let expected = engine.segment_head(next).unwrap();
        feeds.missing_clip.store(true, Ordering::Relaxed);
        feeds.fail.store(true, Ordering::Relaxed);
        let actual = if transfer {
            let data = engine.checkpoint().unwrap();
            let line = data.iter().position(|b| *b == b'\n').unwrap();
            let mut header: Value = serde_json::from_slice(&data[..line]).unwrap();
            // Pre-scoping workers store a URL-only job and its standby owner.
            let url = SECONDARY.replace("list.m3u8", "102.ts");
            let clip = header["cache"]
                .as_object()
                .unwrap()
                .values()
                .find(|clip| clip["url"] == url)
                .unwrap()
                .clone();
            header["schema"] = json!(2);
            header["cache"] = json!({&url: clip});
            header["state"]["standby_links"] = json!({next: [url]});
            let mut legacy = serde_json::to_vec(&header).unwrap();
            legacy.extend_from_slice(&data[line..]);
            let restored = Engine::restore(&legacy, feeds.clone()).unwrap();
            restored.segment(next).unwrap()
        } else {
            let page = engine.playlist().unwrap();
            assert_eq!(engine.status()["activeSource"], 2);
            engine
                .segment(page.lines().find(|line| line.ends_with(".ts")).unwrap())
                .unwrap()
        };
        assert_eq!(actual, expected);
    }
}

#[cfg(feature = "desktop")]
#[test]
fn a_verified_standby_download_expires_with_the_advertised_clip() {
    for preferred in [false, true] {
        let (feeds, engine) = playing_with_verified_peer(101);
        feeds.edge.store(101, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        let name = page.lines().last().unwrap();
        engine.buffer.retain(&[]);
        if preferred {
            engine.state.lock().unwrap().preferred = Some(1);
        }
        feeds.missing_clip.store(true, Ordering::Relaxed);
        let clip = engine.segment_head(name).unwrap();
        assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
        assert_eq!(engine.status()["activeSource"], 1);
        assert!(engine.state.lock().unwrap().fallback_links.is_empty());
        let engine = if preferred {
            Engine::restore(&engine.checkpoint().unwrap(), feeds.clone()).unwrap()
        } else {
            engine
        };
        assert_rescue_expires(&feeds, &engine, name);
    }
}

#[test]
fn a_preferred_standby_does_not_change_the_identity_of_a_live_mirror_clip() {
    struct Signed;
    impl provider::PlaylistReader for Signed {
        fn read(&self, _: &str, _: bool) -> Result<Vec<u8>> {
            Ok(format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:101\n\
                 #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:04Z\n#EXTINF:{DURATION},\n101.ts?sig=fresh\n"
            ).into_bytes())
        }
    }
    let (feeds, engine) = playing_with_verified_peer(101);
    {
        let mut s = engine.state.lock().unwrap();
        s.preferred = Some(1);
        s.peers[0].previous.push(provider::PlaylistUrl {
            reader: Some(Arc::new(Signed)),
            .."https://hs.embedse.com/a/other.m3u8".into()
        });
        let peer = &mut s.peers[1];
        peer.url = "https://hs.embedse.com/offline/list.m3u8".into();
        let raw = peer.raw.as_mut().unwrap();
        raw.links.insert(
            raw.edge().name.clone(),
            "https://hs.embedse.com/offline/101.ts".into(),
        );
    }
    feeds.edge.store(101, Ordering::Relaxed);
    feeds.missing_clip.store(true, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    assert_eq!(engine.status()["lastSequence"], 101);
    let clip = engine.segment(page.lines().last().unwrap()).unwrap();
    assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
}

#[test]
fn a_withheld_shorter_playlist_cannot_expire_the_returned_links() {
    let (feeds, engine) = playing();
    let previous = engine
        .state
        .lock()
        .unwrap()
        .view
        .as_ref()
        .unwrap()
        .body
        .clone();
    feeds.edge.store(103, Ordering::Relaxed);
    feeds.primary_count.store(4, Ordering::Relaxed);
    feeds.missing_clip.store(true, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    assert_eq!(page, previous);
    let first = page.lines().find(|l| l.ends_with(".ts")).unwrap();
    engine.state.lock().unwrap().last_access = Some(Instant::now() - interval(5.0 * DURATION));
    assert!(!engine.expires_in().unwrap().is_zero());
    engine.expire();
    assert!(engine.active());
    assert!(!engine.segment(first).unwrap().is_empty());
    engine.state.lock().unwrap().last_access = Some(Instant::now() - interval(17.0 * DURATION));
    engine.expire();
    assert!(!engine.active());
}

#[test]
fn retry_unavailable_successor_while_buffered() {
    let (feeds, e) = playing();
    feeds.edge.store(101, Ordering::Relaxed);
    feeds.missing_clip.store(true, Ordering::Relaxed);
    let original = e.state.lock().unwrap().view.as_ref().unwrap().body.clone();
    let retry = e.playlist().unwrap();
    assert_eq!(e.status()["activeSource"], 1);
    assert_eq!(retry, original);
    assert_eq!(e.status()["deferredSwitches"], 1);
    assert_eq!(feeds.backup_clips.load(Ordering::Relaxed), 0);
    feeds.missing_clip.store(false, Ordering::Relaxed);
    let page = e.playlist().unwrap();
    let next = e.segment(page.lines().last().unwrap()).unwrap();
    assert_eq!(timing::first_video(&next), Some(101 * TICKS));
    assert_eq!(e.status()["emergencySwitches"], 0);
}

#[test]
fn failed_live_edge_preserves_the_unpublished_tail() {
    for defer in [false, true] {
        let (feeds, e) = playing();
        feeds.edge.store(102, Ordering::Relaxed);
        feeds.backup.store(102, Ordering::Relaxed);
        feeds.missing_clip.store(true, Ordering::Relaxed);
        if defer {
            e.playlist().unwrap();
            assert_eq!(e.status()["deferredSwitches"], 1);
            feeds.missing_clip.store(false, Ordering::Relaxed);
            feeds.fail.store(true, Ordering::Relaxed);
        }
        late(&e, 0.0);
        let page = e.playlist().unwrap();
        let name = page.lines().find(|line| line.ends_with(".ts")).unwrap();
        let state = e.state.lock().unwrap();
        assert_eq!(
            state.view.as_ref().unwrap().links[name],
            "https://hs.embedse.com/b/101.ts"
        );
    }
}

#[test]
fn returning_to_an_earlier_source_can_use_its_undelivered_tail() {
    let (feeds, engine) = playing();
    feeds.edge.store(102, Ordering::Relaxed);
    feeds.backup.store(102, Ordering::Relaxed);
    feeds.missing_clip.store(true, Ordering::Relaxed);
    late(&engine, 0.0);
    let page = engine.playlist().unwrap();
    let mut clips = page.lines().filter(|line| line.ends_with(".ts"));
    engine.segment(clips.next().unwrap()).unwrap();
    assert!(engine.segment(clips.next().unwrap()).is_err());
    let returned = engine.playlist().unwrap();
    let next = returned.lines().find(|line| line.ends_with(".ts")).unwrap();
    assert_eq!(
        engine.state.lock().unwrap().view.as_ref().unwrap().links[next],
        "https://hs.embedse.com/a/102.ts"
    );
    assert_eq!(
        timing::first_video(&engine.segment(next).unwrap()),
        Some(102 * TICKS)
    );
}

#[test]
fn missing_successor_still_switches_when_buffer_is_depleted() {
    let (feeds, e) = playing();
    feeds.edge.store(101, Ordering::Relaxed);
    feeds.missing_clip.store(true, Ordering::Relaxed);
    late(&e, 0.0);
    e.state.lock().unwrap().play_until = Some(Instant::now() - interval(DURATION));
    let page = e.playlist().unwrap();
    assert!(page.contains("#EXT-X-DISCONTINUITY\n"));
    assert_eq!(e.status()["emergencySwitches"], 1);
    e.segment(page.lines().find(|line| line.ends_with(".ts")).unwrap())
        .unwrap();
    let report = e.status();
    assert_eq!(report["lastHandoffReason"], "liveEdge");
    assert_eq!(report["lastAlignment"], "noBuffer");
    assert_eq!(report["overlapTrims"], 0);
    assert!(report["lastOverlapTrimSeconds"].is_null());
    assert!(report["lastHandoffShortfallSeconds"].as_f64().unwrap() >= DURATION);
}

#[test]
fn advancing_during_backup_validation_cancels_the_stale_cut() {
    let (feeds, e) = playing();
    feeds.edge.store(101, Ordering::Relaxed);
    e.playlist().unwrap();
    let view = e.state.lock().unwrap().view.clone().unwrap();
    let player = e.clone();
    let name = view.edge().name.clone();
    *feeds.on_backup_clip.lock().unwrap() = Some(Box::new(move || {
        player.segment(&name).unwrap();
    }));
    let result = e.handoff(0, &view, "playlist").unwrap();
    assert_eq!(result, view.body);
    assert_eq!(e.state.lock().unwrap().last, view.edge().name);
    assert_eq!(e.status()["activeSource"], 1);
    assert_eq!(e.status()["emergencySwitches"], 0);
}

#[test]
fn a_standby_regression_cannot_replay_verified_footage() {
    for mirror in [false, true] {
        let (feeds, e) = playing_with_verified_peer(100);
        if mirror {
            let mut s = e.state.lock().unwrap();
            s.peers[1].url = "https://hs.embedse.com/offline/list.m3u8".into();
            s.peers[1].backups = broadcast(PRIMARY, &[SECONDARY]).backups.into();
        }
        feeds.fail.store(true, Ordering::Relaxed);
        late(&e, 0.0);
        for seq in [99, 100] {
            feeds.backup.store(seq, Ordering::Relaxed);
            assert!(e.playlist().is_err(), "mirror={mirror}, seq={seq}");
            assert_eq!(e.status()["activeSource"], 1);
        }
        feeds.backup.store(101, Ordering::Relaxed);
        let page = e.playlist().unwrap();
        assert_eq!(e.status()["seamlessSwitches"], 1);
        let clip = e.segment(page.lines().last().unwrap()).unwrap();
        assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
    }
}

fn wait_for_probe(e: &Engine) {
    let started = Instant::now();
    while e.state.lock().unwrap().probing {
        assert!(started.elapsed() < SOCKET_TIMEOUT);
        thread::yield_now();
    }
}

#[test]
fn only_a_competing_sample_can_delay_a_standby_comparison() {
    for (short, shared) in [
        (true, None),
        (false, Some(1)),
        (false, Some(2)),
        (false, None),
    ] {
        let (_, e) = playing_with(&[PRIMARY, SECONDARY, "https://hs.embedse.com/c/list.m3u8"]);
        let (view, item) = {
            let mut s = e.state.lock().unwrap();
            s.probing = false;
            if short {
                // The other standby has no footage this far behind live.
                let clips = &mut s.peers[1].raw.as_mut().unwrap().window.segments;
                clips.drain(..clips.len() - 1);
            }
            if shared == Some(1) {
                s.peers[1].raw = s.view.clone();
            } else if shared == Some(2) {
                s.peers[2].url = PRIMARY.into();
            }
            s.peers[2].sampled = Some(Instant::now());
            s.peers[2].checked = None;
            s.counters.delivered = 188 * (188 / 4);
            let view = s.view.clone().unwrap();
            let item = view.window.segments.iter().rev().nth(1).unwrap().clone();
            (view, item)
        };
        e.probe(Some((view, item, Some(packet(99 * TICKS).into()))));
        wait_for_probe(&e);
        let s = e.state.lock().unwrap();
        assert_eq!(
            s.peers[2].verified(),
            short || shared.is_some(),
            "short={short}, shared={shared:?}"
        );
        assert_eq!(
            s.counters.sampled,
            if short || shared == Some(1) { 188 } else { 0 }
        );
    }
}

#[test]
fn a_failed_or_stale_probe_keeps_the_verified_position() {
    for offline in [true, false] {
        let (feeds, e) = playing_with_verified_peer(100);
        feeds.backup.store(99, Ordering::Relaxed);
        {
            let mut s = e.state.lock().unwrap();
            s.probing = false;
            s.peers[1].checked = None;
            if offline {
                s.peers[1].url = "https://hs.embedse.com/offline/list.m3u8".into();
            }
        }
        e.probe(None);
        wait_for_probe(&e);
        let mut s = e.state.lock().unwrap();
        assert!(s.peers[1].verified(), "offline={offline}");
        assert!(!s.peers[1].healthy());
        s.peers[1].url = SECONDARY.into();
        drop(s);
        feeds.backup.store(100, Ordering::Relaxed);
        feeds.fail.store(true, Ordering::Relaxed);
        late(&e, 0.0);
        assert!(e.playlist().is_err());
    }
}

#[test]
fn relinking_a_verified_standby_does_not_make_its_last_clip_new() {
    let (feeds, engine) = playing_with_verified_peer(100);
    let renamed = Relinked::with_times(
        format!(
            "#EXT-X-MEDIA-SEQUENCE:100\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n\
             #EXTINF:{DURATION},\nhttps://cdn.embedse.com/100.ts\n"
        ),
        [100 * TICKS],
    );
    let page = Loaded::load(renamed.as_ref(), &SECONDARY.into(), 1).unwrap();
    let view = {
        let mut s = engine.state.lock().unwrap();
        assert!(s.update_standby(1, Ok(page)));
        s.view.clone().unwrap()
    };
    assert!(engine.handoff(0, &view, "stalled").is_err());
    assert_eq!(feeds.backup_clips.load(Ordering::Relaxed), 0);
    feeds.backup.store(101, Ordering::Relaxed);
    engine.handoff(0, &view, "stalled").unwrap();
}

#[test]
fn aligned_backup_several_segments_behind_must_catch_up_before_cut() {
    let (feeds, e) = playing();
    let view = {
        let mut s = e.state.lock().unwrap();
        let view = s.view.clone().unwrap();
        let main = &view.window.segments[view.window.segments.len() - 3];
        let other = s.peers[1].raw.as_ref().unwrap().edge();
        let p = packet(98 * TICKS);
        s.peers[1].evidence = Some(alignment::identify(main, &p, other, &p));
        view
    };
    assert!(e.handoff(0, &view, "stalled").is_err());
    assert_eq!(feeds.backup_clips.load(Ordering::Relaxed), 0);
    assert_eq!(e.status()["skippedRepeatWindows"], 1);
    feeds.backup.store(103, Ordering::Relaxed);
    let page = e.handoff(0, &view, "stalled").unwrap();
    let name = page.lines().find(|l| l.ends_with(".ts")).unwrap();
    assert!(e.state.lock().unwrap().view.as_ref().unwrap().links[name].ends_with("/103.ts"));
}

#[derive(Default)]
struct Sliding {
    a: AtomicU64,
    b: AtomicU64,
    numbered_primary: bool,
    numbered_backup: bool,
    sequence_origin: Option<u64>,
    clockless: bool,
    backup_clockless: Option<bool>,
    backup_loses_dates_at: Option<u64>,
    break_at: Option<u64>,
    signed: bool,
    expand: bool,
    rotate: bool,
    reset: bool,
    ended: AtomicBool,
    fail: AtomicBool,
}

impl Loader for Sliding {
    fn resolve(&self, backup: &provider::Backup) -> Option<provider::PlaylistUrl> {
        Some(backup.name.clone().into())
    }
    fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
        if url.ends_with("/1.ts?sig=expired") {
            bail!("old signature expired");
        }
        let url = url.split('?').next().unwrap();
        if url.ends_with(".ts") {
            let n: i64 = url
                .rsplit('/')
                .next()
                .unwrap()
                .trim_end_matches(".ts")
                .parse()?;
            let ticks = if self.reset && n >= 3 { n - 3 } else { n };
            return Ok(packet(ticks * 4 * timing::HZ));
        }
        let main = url == PRIMARY;
        if (main || url.contains("/offline/")) && self.fail.load(Ordering::Relaxed) {
            bail!("offline")
        }
        let start = if main { &self.a } else { &self.b }.load(Ordering::Relaxed);
        let mut page = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:4\n");
        if (main && self.numbered_primary) || (!main && self.numbered_backup) {
            page += &format!(
                "#EXT-X-MEDIA-SEQUENCE:{}\n",
                self.sequence_origin.unwrap_or(100) + start
            );
        }
        if self.break_at.is_some_and(|n| n < start) {
            page += "#EXT-X-DISCONTINUITY-SEQUENCE:1\n";
        }
        let clockless = if main {
            self.clockless
        } else {
            self.backup_clockless.unwrap_or(self.clockless)
        };
        let count = if self.expand && start == 0 { 5 } else { 3 };
        let signature = match (self.signed, main) {
            (false, _) => "",
            (true, true) => "?sig=expired",
            (true, false) => "?sig=fresh",
        };
        for n in start..start + count {
            if self.break_at == Some(n) {
                page += "#EXT-X-DISCONTINUITY\n";
            }
            if !clockless
                && (main || self.backup_loses_dates_at.is_none_or(|at| start < at))
                && (n == start || self.break_at == Some(n))
            {
                page += &format!("#EXT-X-PROGRAM-DATE-TIME:2026-12-26T12:00:{:02}Z\n", n * 4);
            }
            let host = if self.rotate && start == 2 && n == 2 {
                "cdn"
            } else {
                "hs"
            };
            page += &format!("#EXTINF:4,\nhttps://{host}.embedse.com/shared/{n}.ts{signature}\n");
        }
        if main && self.ended.load(Ordering::Relaxed) {
            page += "#EXT-X-ENDLIST\n";
        }
        Ok(page.into_bytes())
    }
}

impl Sliding {
    fn playing(self: &Arc<Self>) -> Arc<Engine> {
        let e = Engine::new(vec![broadcast(PRIMARY, &[])], self.clone());
        let page = e.playlist().unwrap();
        e.state.lock().unwrap().probing = true;
        e.segment(page.lines().last().unwrap()).unwrap();
        e
    }

    fn with_backup(self: &Arc<Self>) -> Arc<Engine> {
        let e = self.playing();
        e.state
            .lock()
            .unwrap()
            .peers
            .push(Peer::new(broadcast(SECONDARY, &[])));
        e
    }
}

#[test]
fn a_slide_retains_the_clock_before_the_first_completed_get() {
    // Compare no slide, a slide between GETs and slides before either GET.
    for (slides, read_before, first_get) in [
        (0, true, 1),
        (1, true, 1),
        (1, false, 1),
        (1, false, 0),
        (2, false, 0),
        (2, false, 1),
    ] {
        let feeds = Arc::new(Sliding {
            numbered_primary: true,
            reset: true,
            ..Sliding::default()
        });
        // The encoder restarts at clip 3.
        feeds.a.store(2, Ordering::Relaxed);
        let e = Engine::new(vec![broadcast(PRIMARY, &[])], feeds.clone());
        let page = e.playlist().unwrap();
        let names: Vec<_> = page.lines().filter(|s| s.ends_with(".ts")).collect();
        if read_before {
            assert_eq!(timing::first_video(&e.segment(names[1]).unwrap()), Some(0));
        }
        for n in 1..=slides {
            feeds.a.store(2 + n, Ordering::Relaxed);
            e.playlist().unwrap();
            assert!(e.state.lock().unwrap().retired.contains_key(names[0]));
        }
        #[cfg(feature = "desktop")]
        let e = Engine::restore(&e.checkpoint().unwrap(), feeds).unwrap();
        if first_get == 0 {
            let first = e.segment(names[0]).unwrap();
            assert_eq!(timing::first_video(&first), Some(8 * timing::HZ));
            assert_eq!(
                timing::first_video(&e.segment(names[1]).unwrap()),
                Some(12 * timing::HZ)
            );
            assert_eq!(e.segment(names[0]).unwrap(), first);
            assert_eq!(
                timing::first_video(&e.segment(names[2]).unwrap()),
                Some(16 * timing::HZ)
            );
        } else {
            assert_eq!(timing::first_video(&e.segment(names[1]).unwrap()), Some(0));
            let first = e.segment(names[0]).unwrap();
            assert_eq!(
                timing::first_video(&first),
                Some((-4 * timing::HZ) & timing::MASK)
            );
            assert_eq!(e.segment(names[0]).unwrap(), first);
            if slides < 2 {
                assert_eq!(e.state.lock().unwrap().last, names[1]);
            }
            assert_eq!(
                timing::first_video(&e.segment(names[2]).unwrap()),
                Some(4 * timing::HZ)
            );
        }
        assert!(e.state.lock().unwrap().startup_offsets.is_empty());
    }
}

#[test]
fn a_dated_reload_does_not_repeat_clips_before_a_discontinuity() {
    struct Break(AtomicBool);
    impl Loader for Break {
        fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
            if !url.ends_with(".m3u8") {
                return Ok(packet(0));
            }
            let page = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n#EXTINF:4,\na.ts\n#EXT-X-DISCONTINUITY\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:04Z\n#EXTINF:4,\nb.ts\n";
            if self.0.load(Ordering::Relaxed) {
                Ok((page.replace(",\n", ",\nx/") + "#EXTINF:4,\nx/c.ts\n").into_bytes())
            } else {
                Ok(page.as_bytes().to_vec())
            }
        }
    }
    let source = Arc::new(Break(AtomicBool::new(false)));
    let e = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
    let old = e.playlist().unwrap();
    e.segment(old.lines().last().unwrap()).unwrap();
    source.0.store(true, Ordering::Relaxed);
    let page = e.playlist().unwrap();
    let window = crate::timeline::parse(&page).unwrap().unwrap();
    assert_eq!(window.segments.len(), 1);
    assert_eq!(window.segments[0].sequence, Some(2));
    assert_eq!(window.segments[0].discontinuity, 1);
    assert_eq!(window.segments[0].clock, Some(8.0));
    assert_eq!(e.playlist().unwrap(), page);
}

#[test]
fn dated_slides_keep_positions_when_hosts_change_or_history_grows() {
    for (start, base) in [(2, 1), (0, 0)] {
        let feeds = Arc::new(Sliding {
            rotate: true,
            expand: true,
            ..Sliding::default()
        });
        feeds.a.store(1, Ordering::Relaxed);
        let e = feeds.playing();
        let old = e.state.lock().unwrap().view.clone().unwrap();
        feeds.a.store(start, Ordering::Relaxed);
        let page = e.playlist().unwrap();
        let window = crate::timeline::parse(&page).unwrap().unwrap();
        assert_eq!(window.segments[0].sequence, Some(base));
        assert_eq!(window.segments[2 - base as usize].name, old.edge().name);
        let edge = window.segments.last().unwrap();
        assert_eq!(edge.sequence, Some(3));
        assert_eq!(
            timing::first_video(&e.segment(&edge.name).unwrap()),
            Some(16 * timing::HZ)
        );
        assert_eq!(e.playlist().unwrap(), page);
    }
}

#[test]
fn dated_unnumbered_backup_can_take_over_and_reload() {
    let feeds = Arc::new(Sliding {
        numbered_primary: true,
        ..Sliding::default()
    });
    let e = feeds.with_backup();
    feeds.fail.store(true, Ordering::Relaxed);
    late(&e, 0.0);
    for n in 1..=3 {
        feeds.b.store(n, Ordering::Relaxed);
        let page = e.playlist().unwrap();
        let window = crate::timeline::parse(&page).unwrap().unwrap();
        let edge = window.segments.last().unwrap();
        assert_eq!(edge.sequence, Some(102 + n));
        assert_eq!(
            timing::first_video(&e.segment(&edge.name).unwrap()),
            Some((n as i64 + 2) * 4 * timing::HZ)
        );
    }
}

#[test]
fn a_verified_unnumbered_feed_continues_after_the_final_unread_clip() {
    let feeds = Arc::new(Sliding {
        numbered_primary: true,
        ..Sliding::default()
    });
    let e = feeds.with_backup();
    let backup = Loaded::load(feeds.as_ref(), &SECONDARY.into(), 1).unwrap();
    {
        let mut s = e.state.lock().unwrap();
        let data = packet(8 * timing::HZ);
        let proof = alignment::identify(
            s.view.as_ref().unwrap().edge(),
            &data,
            backup.view.edge(),
            &data,
        );
        s.peers[1].update(backup);
        s.peers[1].evidence = Some(proof);
    }
    feeds.a.store(1, Ordering::Relaxed);
    feeds.b.store(2, Ordering::Relaxed);
    feeds.ended.store(true, Ordering::Relaxed);
    for n in [3, 4] {
        let page = e.playlist().unwrap();
        assert!(!page.contains("#EXT-X-ENDLIST"));
        let bytes = e.segment(page.lines().last().unwrap()).unwrap();
        assert_eq!(timing::first_video(&bytes), Some(n * 4 * timing::HZ));
    }
    assert_eq!(e.status()["seamlessSwitches"], 1);
}

#[test]
fn an_unnumbered_mirror_can_continue_across_a_date_tag_change() {
    for clockless in [true, false] {
        for start in [1, 3] {
            let feeds = Arc::new(Sliding {
                clockless,
                backup_clockless: Some(!clockless),
                b: start.into(),
                ..Sliding::default()
            });
            let engine = feeds.playing();
            engine.state.lock().unwrap().peers[0].backups =
                broadcast(PRIMARY, &[SECONDARY]).backups.into();
            feeds.ended.store(true, Ordering::Relaxed);
            let page = engine.playlist().unwrap();
            // Only an actual overlap can establish continuity with one clock.
            assert_eq!(page.contains("#EXT-X-ENDLIST"), start == 3);
            if start == 1 {
                let next = engine.segment(page.lines().last().unwrap()).unwrap();
                assert_eq!(timing::first_video(&next), Some(12 * timing::HZ));
            }
        }
    }
}

#[test]
fn a_numbered_mirror_can_refresh_a_signed_link_across_a_date_tag_change() {
    for clockless in [true, false] {
        let feeds = Arc::new(Sliding {
            numbered_primary: true,
            numbered_backup: true,
            clockless,
            backup_clockless: Some(!clockless),
            signed: true,
            ..Sliding::default()
        });
        let engine = Engine::new(vec![broadcast(PRIMARY, &[SECONDARY])], feeds);
        let page = engine.playlist().unwrap();
        let name = page
            .lines()
            .filter(|line| line.ends_with(".ts"))
            .nth(1)
            .unwrap();
        let clip = engine.segment(name).unwrap();
        assert_eq!(timing::first_video(&clip), Some(4 * timing::HZ));
        assert!(
            engine.state.lock().unwrap().view.as_ref().unwrap().links[name].ends_with("?sig=fresh")
        );
    }
}

#[test]
fn standby_mirrors_establish_their_own_sequence_after_numbering_changes() {
    for (origin, dated) in [(10, true), (200, false)] {
        let feeds = Arc::new(Sliding {
            numbered_backup: true,
            sequence_origin: Some(origin),
            backup_clockless: Some(!dated),
            b: 3.into(),
            ..Sliding::default()
        });
        let engine = feeds.playing();
        let url = "https://hs.embedse.com/offline/list.m3u8";
        let mut standby = Peer::new(broadcast(url, &[SECONDARY]));
        // The standby reached the same footage before its URL went offline.
        for numbered_backup in [false, true] {
            let prior = Sliding {
                numbered_backup,
                ..Sliding::default()
            };
            assert!(standby.update(Loaded::load(&prior, &standby.url, 1).unwrap()));
        }
        feeds.fail.store(true, Ordering::Relaxed);
        let old = {
            let mut state = engine.state.lock().unwrap();
            state.peers.push(standby);
            state.view.clone().unwrap()
        };
        let result = engine.handoff(0, &old, "stalled");
        assert_eq!(result.is_ok(), dated, "mirror origin {origin}");
        if let Ok(page) = result {
            let name = page.lines().find(|l| l.ends_with(".ts")).unwrap();
            assert_eq!(
                timing::first_video(&engine.segment(name).unwrap()),
                Some(12 * timing::HZ)
            );
            assert_eq!(engine.state.lock().unwrap().peers[1].url, SECONDARY);
        }
    }
}

#[test]
fn a_numbered_mirror_can_lose_dates_after_taking_over_an_unnumbered_feed() {
    let feeds = Arc::new(Sliding {
        numbered_backup: true,
        backup_loses_dates_at: Some(2),
        break_at: Some(4),
        ..Sliding::default()
    });
    let engine = feeds.playing();
    engine.state.lock().unwrap().peers[0].backups = broadcast(PRIMARY, &[SECONDARY]).backups.into();
    feeds.ended.store(true, Ordering::Relaxed);
    #[cfg(feature = "desktop")]
    let mut engine = engine;
    for start in 1..=5 {
        #[cfg(feature = "desktop")]
        if start == 2 {
            engine = Engine::restore(&engine.checkpoint().unwrap(), feeds.clone()).unwrap();
        }
        feeds.b.store(start, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        let window = crate::timeline::parse(&page).unwrap().unwrap();
        assert!(window.live);
        assert_eq!(window.segments[0].sequence, Some(start));
        let clip = engine
            .segment(&window.segments.last().unwrap().name)
            .unwrap();
        assert_eq!(
            timing::first_video(&clip),
            Some((start + 2) as i64 * 4 * timing::HZ)
        );
    }
}

#[test]
fn a_mirror_gap_after_a_cut_needs_upstream_evidence() {
    for clockless in [false, true] {
        let feeds = Arc::new(Sliding {
            numbered_primary: true,
            clockless,
            b: 1.into(),
            ..Sliding::default()
        });
        let engine = feeds.with_backup();
        let old = engine.state.lock().unwrap().view.clone().unwrap();
        let page = engine.handoff(0, &old, "playlist").unwrap();
        engine.segment(page.lines().last().unwrap()).unwrap();
        let other = "https://hs.embedse.com/c/list.m3u8";
        engine.state.lock().unwrap().peers[1].backups =
            broadcast(SECONDARY, &[other]).backups.into();
        feeds.b.store(5, Ordering::Relaxed);
        let mirror = engine.mirror_playlist(1, None);
        assert_eq!(mirror.is_some(), !clockless, "clockless={clockless}");
        if let Some(view) = mirror {
            assert!(view.links[&view.window.segments[0].name].ends_with("/5.ts"));
        }
    }
}

#[test]
fn a_live_unnumbered_mirror_can_slide_past_the_next_clip() {
    for (clockless, break_at, accepted) in [
        (false, None, true),
        (true, None, false),
        (false, Some(4), false),
    ] {
        let feeds = Arc::new(Sliding {
            clockless,
            break_at,
            b: 4.into(),
            ..Sliding::default()
        });
        let engine = feeds.playing();
        engine.state.lock().unwrap().peers[0].backups =
            broadcast(PRIMARY, &[SECONDARY]).backups.into();
        feeds.fail.store(true, Ordering::Relaxed);
        let page = engine.playlist();
        assert_eq!(
            page.is_ok(),
            accepted,
            "clockless={clockless} break_at={break_at:?}"
        );
        if let Ok(page) = page {
            let first = page.lines().find(|line| line.ends_with(".ts")).unwrap();
            assert!(
                engine.state.lock().unwrap().view.as_ref().unwrap().links[first].ends_with("/4.ts")
            );
            assert!(!engine.segment(first).unwrap().is_empty());
            feeds.b.store(5, Ordering::Relaxed);
            let next = engine.playlist().unwrap();
            assert_ne!(next, page);
        }
    }
}

#[test]
fn a_mirror_can_continue_across_a_later_stream_break() {
    for (numbered_primary, numbered_backup) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        for (first, clockless) in [(1, false), (3, false), (3, true), (4, false), (1, true)] {
            let feeds = Arc::new(Sliding {
                numbered_primary,
                numbered_backup,
                clockless,
                break_at: Some(4),
                ..Sliding::default()
            });
            let engine = feeds.playing();
            engine.state.lock().unwrap().peers[0].backups =
                broadcast(PRIMARY, &[SECONDARY]).backups.into();
            feeds.ended.store(true, Ordering::Relaxed);
            for start in first..=5 {
                feeds.b.store(start, Ordering::Relaxed);
                let page = engine.playlist().unwrap();
                // A later period alone cannot establish the connection.
                let numbered = numbered_primary && numbered_backup;
                let shared = !numbered_primary && !numbered_backup && first == 1;
                if first == 4 || (clockless && !numbered && !shared) {
                    assert!(page.contains("#EXT-X-ENDLIST"));
                    break;
                }
                assert!(
                    !page.contains("#EXT-X-ENDLIST"),
                    "first={first}, clockless={clockless}, numbered={numbered_primary}/{numbered_backup}"
                );
                let name = page.lines().last().unwrap();
                assert!(
                    engine.state.lock().unwrap().view.as_ref().unwrap().links[name]
                        .ends_with(&format!("/{}.ts", start + 2)),
                    "at {start}"
                );
                let clip = engine.segment(name).unwrap();
                assert_eq!(
                    timing::first_video(&clip),
                    Some((start + 2) as i64 * 4 * timing::HZ)
                );
            }
        }
    }
}

#[test]
fn a_rewritten_overlap_keeps_its_date_for_a_second_switch() {
    for (numbered_backup, play_new) in [(true, true), (false, false), (true, false), (false, true)]
    {
        let feeds = Arc::new(Sliding {
            numbered_primary: true,
            numbered_backup,
            backup_loses_dates_at: Some(2),
            b: 1.into(),
            ..Sliding::default()
        });
        let engine = feeds.with_backup();
        let switch = |from| {
            let old = engine.state.lock().unwrap().view.clone().unwrap();
            engine.handoff(from, &old, "playlist")
        };
        let page = switch(0).unwrap();
        let name = page.lines().last().unwrap();
        engine.segment(name).unwrap();
        feeds.b.store(2, Ordering::Relaxed);
        let page = engine.playlist().unwrap();
        if play_new {
            engine.segment(page.lines().last().unwrap()).unwrap();
        }
        let start = if play_new { 2 } else { 1 };
        feeds.a.store(start, Ordering::Relaxed);
        assert!(
            switch(1).is_err(),
            "numbered={numbered_backup} play_new={play_new}"
        );
        feeds.a.store(start + 1, Ordering::Relaxed);
        let page = switch(1).unwrap();
        let name = page.lines().find(|l| l.ends_with(".ts")).unwrap();
        assert!(
            engine.state.lock().unwrap().view.as_ref().unwrap().links[name]
                .ends_with(&format!("/{}.ts", start + 3))
        );
    }
}

#[test]
fn a_return_can_use_the_undelivered_window_after_the_last_clip_slides_out() {
    for start in [3, 4] {
        let feeds = Arc::new(Sliding::default());
        let e = feeds.with_backup();
        feeds.a.store(3, Ordering::Relaxed);
        feeds.b.store(3, Ordering::Relaxed);
        e.playlist().unwrap();
        let switch = |from| {
            let old = e.state.lock().unwrap().view.clone().unwrap();
            let page = e.handoff(from, &old, "playlist").unwrap();
            page.lines()
                .find(|l| l.ends_with(".ts"))
                .unwrap()
                .to_owned()
        };
        e.segment(&switch(0)).unwrap();
        feeds.a.store(start, Ordering::Relaxed);
        let next = switch(1);
        assert!(e.state.lock().unwrap().view.as_ref().unwrap().links[&next].ends_with("/4.ts"));
        assert_eq!(
            timing::first_video(&e.segment(&next).unwrap()),
            Some(16 * timing::HZ)
        );
    }
}

#[test]
fn unnumbered_mirror_must_advance_past_the_ending() {
    for (numbered_primary, numbered_backup) in [(true, false), (false, true), (false, false)] {
        for start in [0, 1, 3, 4] {
            let feeds = Arc::new(Sliding {
                reset: true,
                numbered_primary,
                numbered_backup,
                ..Sliding::default()
            });
            let e = feeds.playing();
            e.state.lock().unwrap().peers[0].backups =
                broadcast(PRIMARY, &[SECONDARY]).backups.into();
            feeds.ended.store(true, Ordering::Relaxed);
            feeds.b.store(start, Ordering::Relaxed);
            let page = e.playlist().unwrap();
            assert_eq!(
                page.contains("#EXT-X-ENDLIST"),
                !matches!(start, 1 | 3),
                "start={start}, numbered primary={numbered_primary}, numbered backup={numbered_backup}"
            );
            if matches!(start, 1 | 3) {
                let window = crate::timeline::parse(&page).unwrap().unwrap();
                let base = if numbered_primary { 100 } else { 0 };
                assert_eq!(window.segments[0].sequence, Some(base + start));
                let names = page.lines().filter(|line| line.ends_with(".ts"));
                for (n, name) in (start..).zip(names).filter(|(n, _)| *n >= 3) {
                    let clip = e.segment(name).unwrap();
                    assert_eq!(
                        timing::first_video(&clip),
                        Some(n as i64 * 4 * timing::HZ),
                        "start={start}, n={n}"
                    );
                }
                feeds.b.store(start + 1, Ordering::Relaxed);
                let next = crate::timeline::parse(&e.playlist().unwrap())
                    .unwrap()
                    .unwrap();
                assert_eq!(next.segments[0].sequence, Some(base + start + 1));
            }
        }
    }
}

#[test]
fn mixed_numbering_cannot_wrap_the_player_sequence() {
    let feeds = Sliding {
        numbered_primary: true,
        ..Sliding::default()
    };
    let mut old = Loaded::load(&feeds, &PRIMARY.into(), 0).unwrap();
    for (offset, clip) in old.view.window.segments.iter_mut().rev().enumerate() {
        clip.sequence = Some(u64::MAX - offset as u64);
    }
    let mut peer = Peer::new(broadcast(PRIMARY, &[]));
    peer.update(old);
    let mut frozen = Loaded::load(&feeds, &SECONDARY.into(), 0).unwrap();
    assert!(peer.prepare(&mut frozen.view));
    feeds.b.store(1, Ordering::Relaxed);
    let mut next = Loaded::load(&feeds, &SECONDARY.into(), 0).unwrap();
    assert!(!peer.prepare(&mut next.view));
}

#[test]
fn a_dated_final_page_can_change_paths_without_adding_footage() {
    struct Final(AtomicU64);
    impl Loader for Final {
        fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
            if url != PRIMARY {
                return Ok(packet(0));
            }
            let count = self.0.load(Ordering::Relaxed);
            let (start, path) = if count == 0 {
                (1, "")
            } else {
                (3 - count, "vod/")
            };
            let mut page = format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:{:02}Z\n",
                start * 4
            );
            for n in start..3 {
                page += &format!("#EXTINF:4,\n{path}{n}.ts\n");
            }
            if count != 0 {
                page += "#EXT-X-ENDLIST\n";
            }
            Ok(page.into_bytes())
        }
    }
    for count in 1..=3 {
        let source = Arc::new(Final(AtomicU64::new(0)));
        let e = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
        let live = crate::timeline::parse(&e.playlist().unwrap())
            .unwrap()
            .unwrap();
        e.segment(&live.segments[1].name).unwrap();
        source.0.store(count, Ordering::Relaxed);
        let end = e.playlist().unwrap();
        let window = crate::timeline::parse(&end).unwrap().unwrap();
        assert!(!window.live, "recording with {count} clips");
        assert_eq!(window.segments, live.segments[2 - count.min(2) as usize..]);
        assert_eq!(e.playlist().unwrap(), end);
    }
}

#[test]
fn undated_windows_recognize_history_contained_between_the_edges() {
    let feeds = Arc::new(Sliding {
        clockless: true,
        expand: true,
        ..Sliding::default()
    });
    let e = feeds.playing();
    let old = e.playlist().unwrap();
    feeds.a.store(1, Ordering::Relaxed);
    assert_eq!(e.playlist().unwrap(), old);
    let shorter = feeds.playing();
    let last = shorter.state.lock().unwrap().last.clone();
    feeds.a.store(0, Ordering::Relaxed);
    assert_eq!(e.playlist().unwrap(), old);
    let wider = shorter.playlist().unwrap();
    let window = crate::timeline::parse(&wider).unwrap().unwrap();
    assert_eq!(window.segments.len(), 4);
    assert_eq!(window.segments[2].name, last);
    assert_eq!(window.segments[3].sequence, Some(3));
    assert_eq!(shorter.playlist().unwrap(), wider);
}

#[test]
fn older_unnumbered_windows_do_not_create_new_footage() {
    for clockless in [true, false] {
        let feeds = Arc::new(Sliding {
            clockless,
            ..Sliding::default()
        });
        feeds.a.store(1, Ordering::Relaxed);
        let e = feeds.playing();
        let old = e.playlist().unwrap();
        feeds.a.store(0, Ordering::Relaxed);
        assert_eq!(e.playlist().unwrap(), old);
        for (start, base) in [(2, 1), (6, 4)] {
            feeds.a.store(start, Ordering::Relaxed);
            let page = crate::timeline::parse(&e.playlist().unwrap())
                .unwrap()
                .unwrap();
            assert_eq!(page.segments[0].sequence, Some(base));
        }
    }
}

#[test]
fn unnumbered_switches_require_new_footage_before_returning() {
    let feeds = Arc::new(Sliding {
        clockless: true,
        ..Sliding::default()
    });
    let e = feeds.with_backup();
    let switch = |i| {
        let old = e.state.lock().unwrap().view.clone().unwrap();
        e.handoff(i, &old, "playlist")
    };
    for (turn, (i, edge)) in [(0, &feeds.b), (1, &feeds.a), (0, &feeds.b)]
        .into_iter()
        .enumerate()
    {
        if turn != 0 {
            assert!(switch(i).is_err());
        }
        edge.fetch_add(1, Ordering::Relaxed);
        let page = switch(i).unwrap();
        e.segment(page.lines().last().unwrap()).unwrap();
    }
}

#[test]
fn losing_the_delivery_anchor_does_not_permit_old_dated_footage() {
    struct Dated(AtomicBool, bool);
    impl Loader for Dated {
        fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
            if url.ends_with(".ts") {
                return Ok(packet(TICKS));
            }
            let (seq, time) = match url {
                PRIMARY if self.0.load(Ordering::Relaxed) => (102, "08"),
                SECONDARY => (101, "04"),
                _ => (100, "00"),
            };
            let date = if url == SECONDARY && !self.1 {
                String::new()
            } else {
                format!("#EXT-X-PROGRAM-DATE-TIME:2026-12-26T12:00:{time}Z\n")
            };
            Ok(format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:{seq}\n\
                {date}#EXTINF:4,\n{seq}.ts\n"
            )
            .into_bytes())
        }
    }
    for (switch, dated) in [(true, true), (true, false), (false, true)] {
        let loader = Arc::new(Dated(false.into(), dated));
        let e = Engine::new(vec![broadcast(PRIMARY, &[])], loader.clone());
        let first = e.playlist().unwrap();
        e.segment(first.lines().last().unwrap()).unwrap();
        let view = || e.state.lock().unwrap().view.clone().unwrap();
        let add = |url| {
            e.state
                .lock()
                .unwrap()
                .peers
                .push(Peer::new(broadcast(url, &[])))
        };
        if switch {
            add(SECONDARY);
            e.handoff(0, &view(), "playlist").unwrap();
        } else {
            loader.0.store(true, Ordering::Relaxed);
            e.playlist().unwrap();
        }
        add("https://hs.embedse.com/old/list.m3u8");
        assert!(
            e.handoff(usize::from(switch), &view(), "playlist").is_err(),
            "switch={switch}, dated={dated}"
        );
    }
}

#[test]
fn dated_window_rejects_replay_and_uses_first_available_after_a_gap() {
    let mut next = successor(&Segment {
        name: "last".into(),
        duration: 4.0,
        clock: Some(100.0),
        sequence: Some(800),
        discontinuity: 0,
    });
    let alternate = Window {
        segments: (0..6)
            .map(|i| Segment {
                clock: Some(80.0 + 4.0 * i as f64),
                sequence: Some(i),
                ..next.clone()
            })
            .collect(),
        target: 4.0,
        live: true,
    };
    let mut partial = alternate.clone();
    partial.segments[0].clock = None;
    let mut gap = alternate.clone();
    gap.segments[1].clock = None;
    for (period, window) in [(1, &mut partial), (2, &mut gap)] {
        for (i, clip) in window.segments.iter_mut().enumerate() {
            clip.discontinuity = i.min(period) as u64;
        }
    }
    // The last segment ends at 104. The unrelated sequence numbers do not help.
    for (clock, index) in [
        (108.0, None),
        (104.0, None),
        (103.999, None),
        (103.998, Some(5)),
        (103.0, Some(5)),
        (96.0, Some(4)),
        (95.999, Some(4)),
        (95.998, Some(3)),
        (72.0, Some(0)),
    ] {
        next.clock = Some(clock);
        for (window, first) in [(&alternate, 0), (&partial, 1), (&gap, 0)] {
            let expected = index.map(|i: u64| i.max(first));
            assert_eq!(
                cut_position(&next, None, window, 0.0, None).and_then(|s| s.sequence),
                expected,
                "clock={clock}"
            );
        }
    }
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
fn clockless_live_cut_never_rewinds_to_refill_the_buffer() {
    for remaining in [0.0, DURATION, 4.0 * DURATION] {
        let (feeds, e) = playing();
        feeds.backup.store(501, Ordering::Relaxed);
        late(&e, remaining);
        let old = e.state.lock().unwrap().view.clone().unwrap();
        assert!(e.status()["lastHandoffSecondsAgo"].is_null());
        let body = e.handoff(0, &old, "playlist").unwrap();
        let name = body.lines().find(|l| l.ends_with(".ts")).unwrap();
        // Retimed PTS can look perfect while the chosen URL replays old action.
        let view = e.state.lock().unwrap().view.clone().unwrap();
        assert_eq!(view.links[name], "https://hs.embedse.com/b/501.ts");
        assert_eq!(feeds.backup_clips.load(Ordering::Relaxed), 1);
        let status = e.status();
        assert!(status["lastHandoffSecondsAgo"].is_number());
        assert_eq!(status["lastHandoffFromSource"], 1);
        assert_eq!(status["lastHandoffTailSeconds"], 0.0);
    }
}

#[test]
fn clockless_cut_keeps_undelivered_action_including_startup_holdback() {
    for hidden in [false, true] {
        let (feeds, e) = playing();
        let mut old = e.state.lock().unwrap().view.clone().unwrap();
        // Two segments remain after the last delivery. The new feed uses
        // unrelated numbering. Start with its penultimate segment.
        feeds.backup.store(502, Ordering::Relaxed);
        if hidden {
            old.held_back = 2.0 * DURATION;
        } else {
            feeds.edge.store(102, Ordering::Relaxed);
            old = Loaded::load(feeds.as_ref(), &PRIMARY.into(), 0)
                .unwrap()
                .view;
        }
        late(&e, 0.0);
        let body = e.handoff(0, &old, "playlist").unwrap();
        let name = body.lines().find(|l| l.ends_with(".ts")).unwrap();
        let view = e.state.lock().unwrap().view.clone().unwrap();
        assert_eq!(view.links[name], "https://hs.embedse.com/b/501.ts");
        assert_eq!(e.status()["lastHandoffTailSeconds"], DURATION);
    }
}

#[test]
fn clockless_cut_matches_time_across_unequal_segment_lengths() {
    let (feeds, e) = playing();
    let next = successor(e.state.lock().unwrap().view.as_ref().unwrap().edge());
    let mut other = Loaded::load(feeds.as_ref(), &SECONDARY.into(), 1)
        .unwrap()
        .view
        .window;
    // The two newest segments together span one outgoing segment.
    let end = other.segments.len();
    other.segments[end - 1].duration = DURATION / 4.0;
    other.segments[end - 2].duration = DURATION * 3.0 / 4.0;
    let position = |unseen| {
        cut_position(&next, None, &other, unseen, None)
            .unwrap()
            .sequence
    };
    assert_eq!(position(0.0), Some(100));
    assert_eq!(position(DURATION / 2.0), Some(99));
    assert_eq!(position(DURATION), Some(99));
    assert_eq!(position(2.0 * DURATION), Some(98));
    assert_eq!(
        position(other.duration() + DURATION),
        other.segments[0].sequence
    );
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
    assert!(e.handoff(1, &view, "stalled").is_err());
    assert_eq!(e.status()["skippedRepeatWindows"], 1);
}
fn playing_with_verified_peer(edge: u64) -> (Arc<Feeds>, Arc<Engine>) {
    let (feeds, e) = playing();
    feeds.backup.store(edge, Ordering::Relaxed);
    let fresh = Loaded::load(feeds.as_ref(), &SECONDARY.into(), 1).unwrap();
    {
        let mut s = e.state.lock().unwrap();
        let item = s.view.as_ref().unwrap().edge().clone();
        let other = s.peers[1].raw.as_ref().unwrap().edge().clone();
        let p = packet(100 * TICKS);
        s.peers[1].evidence = Some(alignment::identify(&item, &p, &other, &p));
        s.peers[1].update(fresh);
    }
    (feeds, e)
}

fn check_continuation_after_end(feeds: &Feeds, e: &Arc<Engine>) {
    feeds.ended.store(true, Ordering::Relaxed);
    let page = e.playlist().unwrap();
    assert!(!page.contains("#EXT-X-ENDLIST"));
    assert_eq!(e.status()["seamlessSwitches"], 1);
    let clip = e.segment(page.lines().last().unwrap()).unwrap();
    assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
    assert!(!e.playlist().unwrap().contains("#EXT-X-ENDLIST"));
}

#[test]
fn an_ended_feed_can_continue_on_an_exact_verified_successor() {
    let (feeds, e) = playing_with_verified_peer(101);
    check_continuation_after_end(&feeds, &e);
}

#[test]
fn an_ended_feed_accepts_a_shorter_successor_at_the_exact_boundary() {
    struct Shorter;
    impl provider::PlaylistReader for Shorter {
        fn read(&self, _: &str, _: bool) -> Result<Vec<u8>> {
            Ok(
                b"#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:100\n\
                #EXTINF:4.004,\n100.ts\n#EXTINF:3.992,\n101.ts\n"
                    .to_vec(),
            )
        }
    }
    let (feeds, e) = playing_with_verified_peer(100);
    e.state.lock().unwrap().peers[1].url.reader = Some(Arc::new(Shorter));
    check_continuation_after_end(&feeds, &e);
}

struct BadEnd(u64, &'static str);

impl provider::PlaylistReader for BadEnd {
    fn read(&self, _: &str, _: bool) -> Result<Vec<u8>> {
        Ok(format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:{}\n{}\n#EXT-X-ENDLIST\n",
            self.0, self.1
        )
        .into_bytes())
    }
}

#[test]
fn a_changed_link_does_not_advance_a_frozen_sequence() {
    let feeds = test_feeds();
    let mut peer = Peer::new(broadcast(PRIMARY, &[]));
    let mut source: provider::PlaylistUrl = PRIMARY.into();
    source.reader = Some(Arc::new(BadEnd(
        100,
        "#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n#EXTINF:4,\na.ts",
    )));
    assert!(peer.update(Loaded::load(feeds.as_ref(), &source, 0).unwrap()));
    let first = peer.raw.as_ref().unwrap().edge().name.clone();
    let advanced = peer.advanced;
    source.reader = Some(Arc::new(BadEnd(
        100,
        "#EXTINF:4,\nhttps://cdn.embedse.com/a.ts",
    )));
    assert!(peer.update(Loaded::load(feeds.as_ref(), &source, 0).unwrap()));
    assert_ne!(peer.raw.as_ref().unwrap().edge().name, first);
    assert_eq!(peer.advanced, advanced);
}

#[test]
fn a_retimed_numbered_clip_cannot_end_primary_playback() {
    let (feeds, engine) = playing_with(&[PRIMARY]);
    engine.state.lock().unwrap().peers[0].url.reader =
        Some(Arc::new(BadEnd(100, "#EXTINF:3,\n100.ts")));
    assert!(!engine.playlist().unwrap().contains("#EXT-X-ENDLIST"));
    assert_eq!(engine.status()["playlistRegressions"], 1);
    engine.state.lock().unwrap().peers[0].url.reader = None;
    assert!(!engine.playlist().unwrap().contains("#EXT-X-ENDLIST"));
    feeds.edge.store(101, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    let clip = engine.segment(page.lines().last().unwrap()).unwrap();
    assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
}

#[test]
fn rejected_end_marker_cannot_block_the_corrected_live_playlist() {
    let (feeds, e) = playing_with_verified_peer(101);
    check_continuation_after_end(&feeds, &e);
    feeds.fail.store(true, Ordering::Relaxed);
    feeds.backup.store(102, Ordering::Relaxed);
    late(&e, 0.0);
    // A changed duration invalidates the reload before any rewrite.
    e.state.lock().unwrap().peers[1].url.reader = Some(Arc::new(BadEnd(
        101,
        "#EXTINF:3,\n101.ts\n#EXTINF:4.004,\n102.ts",
    )));
    assert!(!e.playlist().unwrap().contains("#EXT-X-ENDLIST"));
    assert_eq!(e.status()["playlistRegressions"], 1);
    assert_eq!(e.status()["playlistRewriteFailures"], 0);
    // A reused number with a different title and path fails the splice check.
    e.state.lock().unwrap().peers[1].url.reader = Some(Arc::new(BadEnd(
        101,
        "#EXTINF:4.004,other\nother.ts\n#EXTINF:4.004,\n102.ts",
    )));
    assert!(e.playlist().is_err());
    assert_eq!(e.status()["playlistRewriteFailures"], 1);
    e.state.lock().unwrap().peers[1].url.reader = None;
    let page = e.playlist().unwrap();
    let clip = e.segment(page.lines().last().unwrap()).unwrap();
    assert_eq!(timing::first_video(&clip), Some(102 * TICKS));
    assert_eq!(e.status()["playlistRegressions"], 1);
}

#[test]
fn a_mirror_with_a_gap_cannot_displace_an_exact_continuation() {
    let (feeds, engine) = playing_with_verified_peer(101);
    let mirror = "https://hs.embedse.com/c/list.m3u8";
    engine.state.lock().unwrap().peers[0].backups = broadcast(PRIMARY, &[mirror]).backups.into();
    // This same-feed mirror starts at 102, but the verified peer still has 101.
    feeds.backup.store(116, Ordering::Relaxed);
    check_continuation_after_end(&feeds, &engine);
}

#[test]
fn a_late_get_cannot_cancel_the_exact_successor_of_an_ended_feed() {
    let (feeds, e) = playing_with_verified_peer(101);
    let older = {
        let s = e.state.lock().unwrap();
        s.view.as_ref().unwrap().window.segments[0].name.clone()
    };
    let reader = e.clone();
    *feeds.on_backup_clip.lock().unwrap() = Some(Box::new(move || {
        reader.segment(&older).unwrap();
    }));
    check_continuation_after_end(&feeds, &e);
}

#[test]
fn an_ended_reload_keeps_the_final_clip_before_a_verified_continuation() {
    for advertised in [false, true] {
        let (feeds, e) = playing_with_verified_peer(102);
        feeds.edge.store(101, Ordering::Relaxed);
        if advertised {
            e.playlist().unwrap();
        }
        feeds.ended.store(true, Ordering::Relaxed);
        for n in [101, 102] {
            let page = e.playlist().unwrap();
            assert!(!page.contains("#EXT-X-ENDLIST"));
            assert!(!page.contains("#EXT-X-PLAYLIST-TYPE:VOD"));
            let clip = e.segment(page.lines().last().unwrap()).unwrap();
            assert_eq!(timing::first_video(&clip), Some(n * TICKS));
        }
        assert_eq!(e.status()["seamlessSwitches"], 1);
    }
}

#[test]
fn an_ended_reload_with_no_newer_footage_remains_terminal() {
    let (feeds, e) = playing_with_verified_peer(101);
    feeds.edge.store(101, Ordering::Relaxed);
    feeds.ended.store(true, Ordering::Relaxed);
    let page = e.playlist().unwrap();
    assert!(page.contains("#EXT-X-ENDLIST"));
    assert!(page.contains("#EXT-X-PLAYLIST-TYPE:VOD"));
}

#[test]
fn a_real_end_is_preserved_when_an_exact_successor_is_unavailable() {
    for (edge, verified, reset) in [(100, true, false), (101, false, false), (101, true, true)] {
        let (feeds, e) = playing_with_verified_peer(edge);
        if !verified {
            e.state.lock().unwrap().peers[1].evidence = None;
        }
        if reset {
            feeds.reset_at.store(101, Ordering::Relaxed);
        }
        feeds.ended.store(true, Ordering::Relaxed);
        assert!(e.playlist().unwrap().contains("#EXT-X-ENDLIST"));
        assert_eq!(e.status()["activeSource"], 1);
    }
}

fn expired_successor() -> (Arc<Feeds>, Arc<Engine>) {
    let (feeds, e) = playing_with_verified_peer(101);
    {
        let mut s = e.state.lock().unwrap();
        let cached = s.peers[1].raw.as_mut().unwrap();
        cached.links.insert(
            cached.edge().name.clone(),
            "https://hs.embedse.com/offline/101.ts".into(),
        );
    }
    (feeds, e)
}

#[test]
fn a_cached_successor_with_an_expired_url_can_be_refreshed() {
    let (feeds, e) = expired_successor();
    let reads = feeds.backup_pages.load(Ordering::Relaxed);
    feeds.ended.store(true, Ordering::Relaxed);
    let page = e.playlist().unwrap();
    assert!(!page.contains("#EXT-X-ENDLIST"));
    assert_eq!(feeds.backup_pages.load(Ordering::Relaxed), reads + 1);
    assert_eq!(e.status()["seamlessSwitches"], 1);
}

#[test]
fn refreshing_an_expired_successor_does_not_wait_for_an_unrelated_probe() {
    let (feeds, e) = expired_successor();
    let (release, waiting) = mpsc::channel();
    let (done, result) = mpsc::channel();
    *feeds.on_other_playlist.lock().unwrap() = Some(Box::new(move || {
        done.send(waiting.recv_timeout(SOCKET_TIMEOUT))?;
        bail!("unavailable")
    }));
    e.state.lock().unwrap().peers.push(Peer::new(broadcast(
        "https://hs.embedse.com/c/list.m3u8",
        &[],
    )));
    feeds.fail.store(true, Ordering::Relaxed);
    e.playlist().unwrap();
    let _ = release.send(());
    assert!(result.recv_timeout(SOCKET_TIMEOUT).unwrap().is_ok());
    assert_eq!(e.status()["seamlessSwitches"], 1);
}

#[test]
fn unusable_standby_evidence_cannot_suppress_a_primary_retry() {
    let (feeds, e) = playing_with_verified_peer(100);
    // Playlist probes keep the standby live, but its 15-clip window
    // eventually loses the durations between the sample and the edge.
    for n in 101..=116 {
        feeds.edge.store(n, Ordering::Relaxed);
        feeds.backup.store(n, Ordering::Relaxed);
        let next = Loaded::load(feeds.as_ref(), &SECONDARY.into(), 1);
        assert!(e.state.lock().unwrap().update_standby(1, next));
        let page = e.playlist().unwrap();
        e.segment(page.lines().last().unwrap()).unwrap();
    }
    feeds.edge.store(117, Ordering::Relaxed);
    feeds.backup.store(117, Ordering::Relaxed);
    {
        let mut s = e.state.lock().unwrap();
        s.probing = false;
        s.peers[1].checked = None;
    }
    e.probe(None);
    {
        let mut s = e.state.lock().unwrap();
        assert!(!s.probing && s.peers[1].checked.is_none());
        s.probing = true;
    }
    *feeds.on_primary_playlist.lock().unwrap() = Some(Box::new(|| bail!("one failed read")));
    e.playlist().unwrap();
    assert_eq!(e.status()["activeSource"], 1);
    assert_eq!(e.status()["playlistRecoveries"], 1);
    feeds.fail.store(true, Ordering::Relaxed);
    e.playlist().unwrap();
    assert_eq!(e.status()["activeSource"], 1);
}

#[test]
fn recent_verified_successor_can_rescue_a_failed_playlist_without_another_lookup() {
    let (feeds, e) = playing_with_verified_peer(101);
    let reads = feeds.backup_pages.load(Ordering::Relaxed);
    feeds.fail.store(true, Ordering::Relaxed);
    let page = e.playlist().unwrap();
    assert!(!page.contains("#EXT-X-DISCONTINUITY\n"));
    assert_eq!(feeds.backup_pages.load(Ordering::Relaxed), reads);
    assert_eq!(e.status()["seamlessSwitches"], 1);
    assert!(e.status()["lastHandoffShortfallSeconds"].is_null());
    // The server runs its expiry check between playlist and segment requests.
    // Only one segment is advertised at this point, but the full feed is live.
    e.state.lock().unwrap().last_access = Some(Instant::now() - interval(TARGET));
    e.expire();
    assert!(e.active());
    e.segment(page.lines().last().unwrap()).unwrap();
    let report = e.status();
    assert_eq!(report["lastHandoffReason"], "playlist");
    assert_eq!(report["lastAlignment"], "seamless");
    assert_eq!(report["overlapTrims"], 0);
    assert_eq!(report["lastHandoffShortfallSeconds"], 0.0);
    assert!(report["estimatedBufferSeconds"].as_f64().unwrap() > DURATION);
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
fn a_stalled_playlist_recovers_on_the_same_feed_before_switching() {
    assert_same_feed_recovery(DURATION);
}

#[test]
fn a_full_timeout_would_leave_too_little_time_for_the_next_reload() {
    // One clip plus the half-target reload interval outlasts the timeout,
    // but cannot fund another reload after that timeout.
    assert_same_feed_recovery(DURATION + TARGET / 2.0);
}

fn assert_same_feed_recovery(remaining: f64) {
    let (feeds, e) = playing();
    feeds.edge.store(101, Ordering::Relaxed);
    let (release, held) = mpsc::channel();
    *feeds.on_primary_playlist.lock().unwrap() = Some(Box::new(move || {
        held.recv()?;
        Ok(())
    }));
    // Hold the primary read until the second read supplies the next playlist.
    late(&e, remaining);
    let body = e.playlist().unwrap();
    let report = e.status();
    release.send(()).unwrap();
    assert_eq!(report["lastSequence"], 101);
    assert_eq!(report["activeSource"], 1);
    assert_eq!(report["playlistRetries"], 1);
    assert_eq!(report["playlistRecoveries"], 1);
    assert!(report["playlistRetryBytes"].as_u64().unwrap() > 0);
    assert_eq!(report["playlistTimeouts"], 0);
    assert_eq!(report["emergencySwitches"], 0);
    assert_eq!(feeds.backup_clips.load(Ordering::Relaxed), 0);
    let clip = e.segment(body.lines().last().unwrap()).unwrap();
    assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
}

#[test]
fn a_healthy_refresh_needs_no_retry_and_a_failed_read_can_be_recovered() {
    let (feeds, e) = playing();
    e.playlist().unwrap();
    assert_eq!(e.status()["playlistRetries"], 0);
    feeds.edge.store(101, Ordering::Relaxed);
    *feeds.on_primary_playlist.lock().unwrap() = Some(Box::new(|| bail!("one failed read")));
    e.playlist().unwrap();
    let report = e.status();
    assert_eq!(report["lastSequence"], 101);
    assert_eq!(report["playlistReadFailures"], 1);
    assert_eq!(report["playlistRetries"], 1);
    assert_eq!(report["playlistRecoveries"], 1);
    assert_eq!(report["playlistRewriteFailures"], 0);
    assert_eq!(report["emergencySwitches"], 0);
}
#[test]
fn verified_handoff_requires_the_next_video_time() {
    check_handoff_order(false);
}

#[test]
fn out_of_order_read_after_handoff_preserves_both_timestamps() {
    check_handoff_order(true);
}

fn check_handoff_order(reverse: bool) {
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
        feeds
            .reset_at
            .store(if reset { 101 } else { 0 }, Ordering::Relaxed);
        feeds
            .backup
            .store(if reverse { 102 } else { 101 }, Ordering::Relaxed);
        let body = e.playlist().unwrap();
        assert_eq!(body.contains("#EXT-X-DISCONTINUITY\n"), reset);
        if reverse {
            assert_reverse_timestamps(&e, &body, 102);
        } else {
            let data = e.segment(body.lines().last().unwrap()).unwrap();
            assert_eq!(timing::first_video(&data), Some(101 * TICKS));
        }
        assert_eq!(e.status()["seamlessSwitches"], u64::from(!reset));
    }
}

// Map media URL suffixes to transport timestamps, independent of playlist changes.
struct Relinked(Mutex<String>, Vec<(&'static str, i64)>);
impl Loader for Relinked {
    fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
        if url.ends_with(".ts") {
            let pts = self
                .1
                .iter()
                .find(|(suffix, _)| url.ends_with(suffix))
                .map_or(0, |(_, pts)| *pts);
            return Ok(packet(pts));
        }
        let page = self.0.lock().unwrap();
        Ok(format!("#EXTM3U\n#EXT-X-TARGETDURATION:4\n{page}").into_bytes())
    }
}

impl Relinked {
    fn with_times<const N: usize>(playlist: String, raw: [i64; N]) -> Arc<Self> {
        let names = ["100.ts", "101.ts", "102.ts", "103.ts", "104.ts"];
        Arc::new(Self(
            Mutex::new(playlist),
            names[..N].iter().copied().zip(raw).collect(),
        ))
    }

    // Split the GETs around a playlist update, transfer to a new desktop
    // worker, then replay every link to check the delivered times are fixed.
    fn check_across_slide<const N: usize>(
        self: &Arc<Self>,
        engine: Arc<Engine>,
        order: [usize; N],
        slide: usize,
        mut check: impl FnMut(&Arc<Engine>, usize),
        reload: impl FnOnce(&Self, &Arc<Engine>),
    ) -> Arc<Engine> {
        for &i in &order[..slide] {
            check(&engine, i);
        }
        reload(self, &engine);
        #[cfg(feature = "desktop")]
        let engine = Engine::restore(&engine.checkpoint().unwrap(), self.clone()).unwrap();
        for &i in order[slide..].iter().chain(&order) {
            check(&engine, i);
        }
        engine
    }

    fn replace_middle(&self, engine: &Arc<Engine>, first: u64, last: u64, encoder: &str) -> String {
        let mut page = format!("#EXT-X-MEDIA-SEQUENCE:{first}\n");
        let prefix = format!("{encoder}-");
        for n in first..=last {
            let host = match n {
                101 => "https://cdn.embedse.com/",
                102.. if !encoder.is_empty() => &prefix,
                _ => "",
            };
            page.push_str(&format!("#EXTINF:4,\n{host}{n}.ts\n"));
        }
        *self.0.lock().unwrap() = page;
        engine.playlist().unwrap()
    }
}

fn relinked_playlist() -> (Arc<Relinked>, Arc<Engine>, String) {
    numbered_playlist(timing::HZ)
}

fn numbered_playlist(last_pts: i64) -> (Arc<Relinked>, Arc<Engine>, String) {
    let source = Arc::new(Relinked(
        Mutex::new(
            "#EXT-X-MEDIA-SEQUENCE:99\n#EXTINF:4,\n99.ts\n\
             #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:08Z\n#EXTINF:4,\n100.ts\n\
             #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:12Z\n#EXTINF:4,\n101.ts\n"
                .into(),
        ),
        vec![
            ("cdn.embedse.com/101.ts", timing::HZ),
            ("101.ts", last_pts),
            ("cut-102.ts", 8 * timing::HZ - 10 * timing::HZ / 25),
            ("original-102.ts", 8 * timing::HZ),
            ("original-103.ts", 12 * timing::HZ),
            ("rounded-102.ts", 8 * timing::HZ + timing::HZ / 25),
            ("rounded-103.ts", 12 * timing::HZ + timing::HZ / 25),
            ("offset-102.ts", 54 * timing::HZ / 10),
            ("offset-103.ts", 94 * timing::HZ / 10),
            ("continued-102.ts", 5 * timing::HZ),
            ("continued-103.ts", 9 * timing::HZ),
            ("longer-102.ts", 5 * timing::HZ),
            ("longer-103.ts", 94 * timing::HZ / 10),
            ("shorter-102.ts", 5 * timing::HZ),
            ("shorter-103.ts", 86 * timing::HZ / 10),
        ],
    ));
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
    let page = engine.playlist().unwrap();
    (source, engine, page)
}

const THREE_GET_ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

fn four_get_orders() -> impl Iterator<Item = [usize; 4]> {
    THREE_GET_ORDERS
        .into_iter()
        .flat_map(|[a, b, c]| [[3, a, b, c], [a, 3, b, c], [a, b, 3, c], [a, b, c, 3]])
}

#[test]
fn any_first_response_can_anchor_a_replacement_before_playback() {
    for order in THREE_GET_ORDERS {
        for slide in 0..=order.len() {
            for first in 101..=103 {
                check_startup(order, slide, first);
            }
        }
    }
}

fn segment_links(page: &str) -> Vec<&str> {
    page.lines().filter(|s| s.ends_with(".ts")).collect()
}

fn startup_links(middle: i64) -> (Arc<Relinked>, Arc<Engine>, String, String) {
    let page = "#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\n100.ts\n\
        #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:14Z\n\
        #EXTINF:4,\n101.ts\n#EXTINF:4,\n102.ts\n";
    let source = Arc::new(Relinked(
        Mutex::new(page.into()),
        vec![
            ("100.ts", 10 * timing::HZ),
            ("cdn.embedse.com/101.ts", 11 * timing::HZ),
            ("101.ts", middle),
            ("102.ts", 18 * timing::HZ),
        ],
    ));
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
    let page = engine.playlist().unwrap();
    let old = segment_links(&page)[1];
    let page = source.replace_middle(&engine, 100, 103, "");
    assert_ne!(old, segment_links(&page)[1]);
    (source, engine, old.to_owned(), page)
}

#[test]
fn an_original_link_can_measure_the_startup_clock_before_its_replacement() {
    for spacing in [44, 36] {
        for start in 100..=103 {
            for slide in 0..=4 {
                for order in THREE_GET_ORDERS {
                    let middle = (100 + spacing) * timing::HZ / 10;
                    let (source, engine, old, page) = startup_links(middle);
                    let names = segment_links(&page);
                    let expected = [10 * timing::HZ, middle, 18 * timing::HZ];
                    let [a, b, c] = order.map(|i| (names[i], expected[i]));
                    let links = [(old.as_str(), middle), a, b, c];
                    let check = |engine: &Arc<Engine>, &(link, expected): &(&str, i64)| {
                        let data = engine.segment(link).unwrap();
                        assert_eq!(
                            timing::first_video(&data),
                            Some(expected),
                            "{order:?} {link} spacing={spacing} start={start} slide={slide}"
                        );
                    };
                    for link in &links[..slide] {
                        check(&engine, link);
                    }
                    source.replace_middle(&engine, start, start + 3, "");
                    #[cfg(feature = "desktop")]
                    let engine = Engine::restore(&engine.checkpoint().unwrap(), source).unwrap();
                    for link in links[slide..].iter().chain(&links) {
                        check(&engine, link);
                    }
                }
            }
        }
    }
}

fn check_startup(order: [usize; 3], slide: usize, first: u64) {
    let (source, engine, old, page) = startup_links(14 * timing::HZ);
    let names = segment_links(&page);
    let read =
        |engine: &Arc<Engine>, name| timing::first_video(&engine.segment(name).unwrap()).unwrap();
    // Any clock origin works, but the spacing and both links must agree.
    let mut start = None;
    let check = |engine: &Arc<Engine>, i: usize| {
        let pts = read(engine, names[i]);
        let origin = pts - i as i64 * 4 * timing::HZ;
        assert_eq!(
            origin,
            *start.get_or_insert(origin),
            "{order:?} slide={slide} first={first} i={i}"
        );
    };
    let engine = source.check_across_slide(engine, order, slide, check, |source, engine| {
        source.replace_middle(engine, first, first + 3, "");
    });
    assert_eq!(read(&engine, &old), start.unwrap() + 4 * timing::HZ);
}

#[test]
fn a_retired_startup_anchor_keeps_spacing_after_a_skipped_replacement() {
    for spacing in [44, 36] {
        for order in [[0, 1, 2], [0, 2, 1]] {
            for start in 102..=104 {
                for slide in 0..=order.len() {
                    let times = [0, 40, 80, 80 + spacing].map(|t| t * timing::HZ / 10);
                    let source = Relinked::with_times(
                        "#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\n100.ts\n\
                         #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:04Z\n\
                         #EXTINF:4,\n101.ts\n#EXTINF:4,\n102.ts\n"
                            .into(),
                        times,
                    );
                    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
                    let old = engine.playlist().unwrap();
                    let page = source.replace_middle(&engine, 101, 103, "");
                    let original = segment_links(&old);
                    let current = segment_links(&page);
                    assert_ne!(original[1], current[0]);
                    // 100 supplies the clock. Skip the replacement at 101.
                    let names = [original[0], current[1], current[2]];
                    let check = |engine: &Arc<Engine>, i: usize| {
                        let clip = engine.segment(names[i]).unwrap();
                        assert_eq!(
                            timing::first_video(&clip),
                            Some([times[0], times[2], times[3]][i]),
                            "{order:?} spacing={spacing} start={start} slide={slide} i={i}"
                        );
                    };
                    source.check_across_slide(engine, order, slide, check, |source, engine| {
                        source.replace_middle(engine, start, start + 2, "");
                    });
                }
            }
        }
    }
}

#[test]
fn earlier_clips_keep_their_spacing_when_a_replacement_or_its_successor_plays_first() {
    for spacing in [44, 36] {
        for order in [[2, 0, 1], [2, 1, 0], [3, 0, 1], [3, 1, 0]] {
            for first in 99..=101 {
                for start in first + 1..=103 {
                    for slide in 0..=order.len() {
                        check_startup_predecessors(spacing, order, first, start, slide);
                    }
                }
            }
        }
    }
}

fn check_startup_predecessors(
    spacing: i64,
    order: [usize; 3],
    first: u64,
    start: u64,
    slide: usize,
) {
    let raw = [100, 100 + spacing, 280, 320].map(|t| t * timing::HZ / 10);
    let source = Arc::new(Relinked(
        Mutex::new(
            "#EXT-X-MEDIA-SEQUENCE:99\n#EXTINF:4,\n99.ts\n#EXTINF:4,\n100.ts\n\
            #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:18Z\n#EXTINF:4,\n101.ts\n"
                .into(),
        ),
        vec![
            ("99.ts", raw[0]),
            ("100.ts", raw[1]),
            ("cdn.embedse.com/101.ts", raw[2]),
            ("102.ts", raw[3]),
        ],
    ));
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
    let original = engine.playlist().unwrap();
    let page = source.replace_middle(&engine, first, 103, "");
    let mut names: Vec<_> = original
        .lines()
        .filter(|s| s.ends_with(".ts"))
        .take(2)
        .collect();
    names.extend(
        page.lines()
            .filter(|s| s.ends_with(".ts"))
            .skip((101 - first) as usize),
    );
    assert_ne!(original.lines().last().unwrap(), names[2]);
    // The replacement or its successor anchors the window. The first
    // original response measures the shift for both earlier clips.
    let [anchor, earlier, _] = order;
    let shift = raw[anchor] - (anchor - earlier) as i64 * 4 * timing::HZ - raw[earlier];
    let expected = [raw[0] + shift, raw[1] + shift, raw[2], raw[3]];
    let check = |engine: &Arc<Engine>, i: usize| {
        let clip = engine.segment(names[i]).unwrap();
        assert_eq!(
            timing::first_video(&clip),
            Some(expected[i]),
            "{order:?} spacing={spacing} first={first} slide={slide} start={start} i={i}"
        );
    };
    source.check_across_slide(engine, order, slide, check, |source, engine| {
        source.replace_middle(engine, start, start + 3, "");
    });
}

#[test]
fn a_late_clip_keeps_its_clock_before_a_discontinuity() {
    let frame = timing::HZ / 25;
    let duration = 4 * timing::HZ;
    // With an explicit cut, the earlier period can retire before any GET.
    // Without a cut, either side of the skipped clip can contain the reset.
    // If 101 itself reveals the reset, the only anchor is the end of 100.
    // Otherwise 102 supplies a measured shift for the new encoder.
    for (cut, slide, raw_second, in_order, late) in [
        (true, false, duration + frame, frame, frame),
        (true, true, duration + 10 * frame, 10 * frame, 10 * frame),
        (false, false, duration + frame, frame, frame),
        (false, false, 2 * duration + frame, 0, frame),
    ] {
        let tag = if cut { "#EXT-X-DISCONTINUITY\n" } else { "" };
        let page = format!(
            "#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\n100.ts\n\
             #EXTINF:4,\n101.ts\n{tag}#EXTINF:4,\n102.ts\n"
        );
        let raw_third = if cut { timing::HZ } else { 3 * duration };
        for (order, offset) in [([2, 1], late), ([1, 2], in_order)] {
            let source = Arc::new(Relinked(
                Mutex::new(page.clone()),
                vec![("101.ts", raw_second), ("102.ts", raw_third)],
            ));
            let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
            let first = engine.playlist().unwrap();
            let names: Vec<_> = first.lines().filter(|s| s.ends_with(".ts")).collect();
            if slide {
                *source.0.lock().unwrap() =
                    "#EXT-X-MEDIA-SEQUENCE:102\n#EXT-X-DISCONTINUITY-SEQUENCE:1\n\
                    #EXTINF:4,\n102.ts\n#EXTINF:4,\n103.ts\n#EXTINF:4,\n104.ts\n"
                        .into();
                engine.playlist().unwrap();
            }
            for i in [0, order[0], order[1], 1] {
                let clip = engine.segment(names[i]).unwrap();
                if i == 1 {
                    assert_eq!(
                        timing::first_video(&clip),
                        Some(duration + offset),
                        "{order:?}, slide={slide}, cut={cut}, raw={raw_second}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_pending_clip_can_use_the_next_correction_even_after_a_slide() {
    let frame = timing::HZ / 25;
    let duration = 4 * timing::HZ;
    // Whichever response arrives first fixes the new encoder's correction.
    // The next must preserve the measured 3.96 s spacing, even after replay.
    for slides in 0..=2 {
        for (order, offset) in [([2, 1, 1], frame), ([1, 2, 1], 0)] {
            let playlist = |first| {
                let mut page = format!("#EXT-X-MEDIA-SEQUENCE:{first}\n");
                for i in first..first + 3 {
                    page.push_str(&format!("#EXTINF:4,\n{i}.ts\n"));
                }
                page
            };
            let source = Arc::new(Relinked(
                Mutex::new(playlist(100)),
                vec![("101.ts", frame), ("102.ts", duration)],
            ));
            let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
            let page = engine.playlist().unwrap();
            let names: Vec<_> = page.lines().filter(|s| s.ends_with(".ts")).collect();
            engine.segment(names[0]).unwrap();
            let advance = |engine: Arc<Engine>, first| {
                *source.0.lock().unwrap() = playlist(first);
                engine.playlist().unwrap();
                #[cfg(feature = "desktop")]
                let engine =
                    Engine::restore(&engine.checkpoint().unwrap(), source.clone()).unwrap();
                engine
            };
            let mut engine = engine;
            for (step, i) in order.into_iter().enumerate() {
                if step < slides {
                    engine = advance(engine, 102 + step);
                }
                let clip = engine.segment(names[i]).unwrap();
                let expected = duration + offset + if i == 2 { duration - frame } else { 0 };
                assert_eq!(
                    timing::first_video(&clip),
                    Some(expected),
                    "{order:?} i={i} slides={slides}"
                );
            }
        }
    }
}

#[test]
fn a_measured_successor_settles_the_replacement_clock() {
    for start in 100..=104 {
        for sign in [1, -1] {
            let source = Arc::new(Relinked(
                Mutex::new(
                    "#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\n100.ts\n\
             #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:12Z\n#EXTINF:4,\n101.ts\n"
                        .into(),
                ),
                vec![
                    ("cdn.embedse.com/101.ts", (40 - 4 * sign) * timing::HZ / 10),
                    ("102.ts", (80 - 4 * sign) * timing::HZ / 10),
                    ("103.ts", 12 * timing::HZ),
                ],
            ));
            let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
            let first = engine.playlist().unwrap();
            let mut original = first.lines().filter(|s| s.ends_with(".ts"));
            engine.segment(original.next().unwrap()).unwrap();
            let page = source.replace_middle(&engine, 100, 103, "");
            let names: Vec<_> = page.lines().filter(|s| s.ends_with(".ts")).collect();
            assert_ne!(original.next().unwrap(), names[1]);
            #[cfg(feature = "desktop")]
            let mut engine = engine;
            for (i, ticks) in [(1, 40), (2, 80), (3, 120 + 4 * sign)] {
                if i == 2 && start > 100 {
                    source.replace_middle(&engine, start, start + 3, "");
                }
                #[cfg(feature = "desktop")]
                {
                    engine =
                        Engine::restore(&engine.checkpoint().unwrap(), source.clone()).unwrap();
                }
                let clip = engine.segment(names[i]).unwrap();
                assert_eq!(
                    timing::first_video(&clip),
                    Some(ticks * timing::HZ / 10),
                    "{i} start={start} sign={sign}"
                );
            }
        }
    }
}

#[test]
fn a_discontinuity_ends_the_previous_replacement_clock() {
    let (source, engine, page) = numbered_playlist(4 * timing::HZ);
    let first = page.lines().filter(|s| s.ends_with(".ts")).nth(1).unwrap();
    engine.segment(first).unwrap();
    *source.0.lock().unwrap() = "#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\n100.ts\n\
        #EXTINF:4,\nhttps://cdn.embedse.com/101.ts\n#EXT-X-DISCONTINUITY\n\
        #EXTINF:4,\ncut-102.ts\n#EXTINF:4,\noriginal-103.ts\n"
        .into();
    let page = engine.playlist().unwrap();
    let names: Vec<_> = page.lines().filter(|s| s.ends_with(".ts")).collect();
    for (i, ticks) in [
        (1, 4 * timing::HZ),
        (2, 8 * timing::HZ),
        (3, 12 * timing::HZ + 10 * timing::HZ / 25),
    ] {
        let clip = engine.segment(names[i]).unwrap();
        assert_eq!(timing::first_video(&clip), Some(ticks), "{i}");
    }
}

#[test]
fn unchanged_clips_keep_their_measured_spacing_in_either_order() {
    // One frame beyond the rounded duration at 25 fps, not a clock reset.
    let raw = [0, 4 * timing::HZ + timing::HZ / 25, 8 * timing::HZ];
    check_spacing(raw, "4", |_| raw);
}

#[test]
fn rounding_can_accumulate_over_skipped_clips() {
    // Both 4.4 s and 4.3 s round to 4. Their sum need not round to 8.
    let raw = [0, 44, 87].map(|t| t * timing::HZ / 10);
    check_spacing(raw, "4", |_| raw);
}

#[test]
fn rounding_includes_the_half_second_boundary() {
    let raw = [0, 35, 75].map(|n| n * timing::HZ / 10);
    check_spacing(raw, "4", |_| raw);
}

#[test]
fn a_late_response_on_the_previous_clock_does_not_close_the_next_estimate() {
    // 100 and 101 are on the old clock; 102 and 103 are 3.6 seconds apart
    // on a new clock. Whichever new timestamp arrives first fixes its shift.
    let raw = [0, 40, 4, 40].map(|n| n * timing::HZ / 10);
    for [a, b, c] in THREE_GET_ORDERS {
        let order = [0, a + 1, b + 1, c + 1];
        let expected = if order.into_iter().find(|&i| i >= 2) == Some(2) {
            [0, 40, 80, 116]
        } else {
            [0, 40, 84, 120]
        };
        let expected = expected.map(|n| n * timing::HZ / 10);
        for start in 101..=104 {
            for slide in 1..=order.len() {
                check_slide(raw, expected, ["4"; _], order, start, slide);
            }
        }
    }
}

#[test]
fn two_unmarked_resets_keep_the_middle_clock() {
    // Neither outer timestamp can time the two middle segments. The first
    // of those two responses measures their encoder, in either direction.
    for spacing in [44, 36] {
        let raw = [0, 0, spacing, 0].map(|t| t * timing::HZ / 10);
        for order in four_get_orders() {
            for start in 101..=104 {
                for slide in 0..=order.len() {
                    let times = read_slide(raw, ["4"; 4], order, start, slide);
                    assert_eq!(
                        delta(times[2], times[1]),
                        raw[2],
                        "{order:?} start={start} slide={slide} raw={raw:?} times={times:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_middle_reset_preserves_the_opposite_clock() {
    // Both ends arrived. The middle clock can replace only the nearer
    // boundary of the remaining estimates, not the unplayed outer clip.
    for (ticks, pairs) in [([0, 44, 0, 36, 0], [0, 2]), ([0, 0, 36, 0, 44], [1, 3])] {
        let raw = ticks.map(|t| t * timing::HZ / 10);
        for [a, b, c] in THREE_GET_ORDERS {
            for [left, right] in [[0, 4], [4, 0]] {
                let order = [left, right, a + 1, b + 1, c + 1];
                for start in 101..=105 {
                    for slide in 0..=order.len() {
                        let times = read_slide(raw, ["4"; 5], order, start, slide);
                        for i in pairs {
                            assert_eq!(
                                delta(times[i + 1], times[i]),
                                raw[i + 1],
                                "{order:?} start={start} slide={slide} raw={raw:?} times={times:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn an_unmarked_reset_keeps_both_measured_spans() {
    for first in [44, 36] {
        for second in [44, 36] {
            let raw = [0, first, 0, second].map(|t| t * timing::HZ / 10);
            for order in [[0, 3, 1, 2], [0, 3, 2, 1], [3, 0, 1, 2], [3, 0, 2, 1]] {
                let origin = if order[0] == 0 { 0 } else { second - 120 };
                let expected =
                    [0, first, 120 - second, 120].map(|t| (origin + t) * timing::HZ / 10);
                for start in 101..=104 {
                    for slide in 0..=order.len() {
                        check_slide(raw, expected, ["4"; _], order, start, slide);
                    }
                }
            }
        }
    }
}

#[test]
fn an_unmarked_reset_uses_the_rounding_span_of_the_matching_clock() {
    // The new encoder restarts at 101. Its first response fixes the shift;
    // the other clips keep their measured spacing in either direction.
    for spacing in [44, 36] {
        let raw = [0, 0, spacing, 2 * spacing].map(|t| t * timing::HZ / 10);
        for [a, b, c] in THREE_GET_ORDERS {
            let order = [0, a + 1, b + 1, c + 1];
            let shift = order[1] as i64 * 4 * timing::HZ - raw[order[1]];
            let expected = [0, shift, raw[2] + shift, raw[3] + shift];
            for start in 101..=104 {
                for slide in 1..=order.len() {
                    check_slide(raw, expected, ["4"; _], order, start, slide);
                }
            }
        }
    }
}

#[test]
fn a_reset_cannot_change_timing_past_a_measured_neighbor() {
    // The correction at 103 must not move 101 across the clock already
    // measured at 102, even if a slide has since retired both clips.
    for sign in [1, -1] {
        let raw = [0, 40 + 4 * sign, 80 + 4 * sign, 120 + 10 * sign].map(|n| n * timing::HZ / 10);
        let expected = [0, raw[1], raw[2], raw[2] + 4 * timing::HZ];
        for start in 101..=104 {
            for slide in 1..=4 {
                check_slide(raw, expected, ["4"; _], [0, 2, 3, 1], start, slide);
            }
        }
    }
}

#[test]
fn a_handoff_keeps_pending_measurements_on_their_own_broadcast() {
    for spacing in [44, 36] {
        for order in four_get_orders() {
            let source = Relinked::with_times(
                "#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\n100.ts\n\
                 #EXT-X-DISCONTINUITY\n#EXTINF:4,\n101.ts\n#EXTINF:4,\n102.ts\n"
                    .into(),
                [0, 0, spacing, 300, 380 - spacing].map(|n| n * timing::HZ / 10),
            );
            let engine = Engine::new(
                vec![broadcast(PRIMARY, &[]), broadcast(SECONDARY, &[])],
                source.clone(),
            );
            let old = engine.playlist().unwrap();
            let old_links = segment_links(&old);
            engine.segment(old_links[0]).unwrap();
            let view = engine.state.lock().unwrap().view.clone().unwrap();
            *source.0.lock().unwrap() =
                "#EXT-X-MEDIA-SEQUENCE:103\n#EXT-X-DISCONTINUITY-SEQUENCE:1\n\
                 #EXTINF:4,\n103.ts\n#EXTINF:4,\n104.ts\n"
                    .into();
            let new = engine.handoff(0, &view, "playlist").unwrap();
            let new_links = segment_links(&new);
            let names = [old_links[1], old_links[2], new_links[0], new_links[1]];
            // Both feeds start at 4 s and round in opposite directions.
            // On each feed the first response anchors that encoder alone.
            let mut expected = [0; 4];
            for (feed, step) in [spacing, 80 - spacing].into_iter().enumerate() {
                let first = order.into_iter().find(|i| i / 2 == feed).unwrap();
                let start = if first % 2 == 0 { 40 } else { 80 - step };
                expected[2 * feed] = start;
                expected[2 * feed + 1] = start + step;
            }
            #[cfg(feature = "desktop")]
            let mut engine = engine;
            for i in order.into_iter().chain(order) {
                let clip = engine.segment(names[i]).unwrap();
                assert_eq!(
                    timing::first_video(&clip),
                    Some(expected[i] * timing::HZ / 10),
                    "{order:?} spacing={spacing} i={i}"
                );
                #[cfg(feature = "desktop")]
                {
                    engine =
                        Engine::restore(&engine.checkpoint().unwrap(), source.clone()).unwrap();
                }
            }
        }
    }
}

#[test]
fn a_slide_after_handoff_keeps_the_new_encoder_spacing() {
    let playlist = |i| format!("#EXT-X-MEDIA-SEQUENCE:{i}\n#EXTINF:4,\n{i}.ts\n");
    for (spacing, order) in [44, 36]
        .into_iter()
        .flat_map(|s| THREE_GET_ORDERS.map(|o| (s, o)))
    {
        let raw = [100, 100 + spacing, 100 + 2 * spacing].map(|n| n * timing::HZ / 10);
        let source = Relinked::with_times(playlist(99), raw);
        let e = Engine::new(
            vec![broadcast(PRIMARY, &[]), broadcast(SECONDARY, &[])],
            source.clone(),
        );
        let page = e.playlist().unwrap();
        e.segment(page.lines().last().unwrap()).unwrap();
        let old = e.state.lock().unwrap().view.clone().unwrap();
        *source.0.lock().unwrap() = playlist(100);
        let cut = e.handoff(0, &old, "playlist").unwrap();
        let mut names = vec![cut.lines().last().unwrap().to_owned()];
        for i in 101..=102 {
            *source.0.lock().unwrap() = playlist(i);
            let page = e.playlist().unwrap();
            names.push(page.lines().last().unwrap().to_owned());
        }
        assert!(e.state.lock().unwrap().awaiting_cut);
        let shift = (1 + order[0] as i64) * 4 * timing::HZ - raw[order[0]];
        #[cfg(feature = "desktop")]
        let mut e = e;
        for i in order.into_iter().chain(order) {
            let data = e.segment(&names[i]).unwrap();
            assert_eq!(
                timing::first_video(&data),
                Some(raw[i] + shift),
                "{order:?} i={i} spacing={spacing}"
            );
            #[cfg(feature = "desktop")]
            {
                e = Engine::restore(&e.checkpoint().unwrap(), source.clone()).unwrap();
            }
        }
    }
}

#[test]
fn skipping_a_short_clip_does_not_hide_its_reset() {
    let raw = [0, 4 * timing::HZ, 4 * timing::HZ];
    check_spacing(raw, "0.2", |order| {
        let origin = if order[0] == 2 { -2 } else { 0 };
        [0, 40, 42].map(|t| (origin + t) * timing::HZ / 10)
    });
}

#[test]
fn a_short_clip_cannot_start_after_its_measured_successor() {
    // A 0.4 s discrepancy fits the preceding 4 s segment's rounding,
    // but allowing it would put the short clip beyond its successor.
    for middle in [44, 42] {
        let raw = [0, middle, 42].map(|t| t * timing::HZ / 10);
        check_spacing(raw, "0.2", |order| {
            let first = order.into_iter().find(|&i| i != 0).unwrap();
            let start = if first == 1 { middle } else { 40 };
            [0, start, start + 2].map(|t| t * timing::HZ / 10)
        });
    }
}

#[test]
fn a_short_clip_cannot_cross_a_fixed_replacement() {
    for order in [[1, 2], [2, 1]] {
        for start in 100..=103 {
            for slide in 0..=order.len() {
                check_short_replacement([0, 44, 46], [0, 40, 42], order, start, slide);
            }
        }
    }
    for order in [[1, 2, 3], [1, 3, 2]] {
        for start in 100..=104 {
            for slide in 0..=order.len() {
                check_short_replacement([0, 44, 84, 86], [0, 44, 80, 82], order, start, slide);
            }
        }
    }
}

fn check_short_replacement<const N: usize, const M: usize>(
    raw: [i64; N],
    expected: [i64; N],
    order: [usize; M],
    start: usize,
    slide: usize,
) {
    let last = 100 + N - 1;
    let playlist = |start, changed| {
        let mut page = format!("#EXT-X-MEDIA-SEQUENCE:{start}\n");
        for n in start..start + N + usize::from(changed) {
            let duration = if n + 1 == last { "0.2" } else { "4" };
            let mut host = "";
            if n == last {
                if changed {
                    host = "https://cdn.embedse.com/";
                } else {
                    page.push_str("#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:16Z\n");
                }
            }
            page.push_str(&format!("#EXTINF:{duration},\n{host}{n}.ts\n"));
        }
        page
    };
    let source = Relinked::with_times(playlist(100, false), raw.map(|n| n * timing::HZ / 10));
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
    let original = engine.playlist().unwrap();
    let old = original.lines().last().unwrap();
    let read = |engine: &Arc<Engine>, name: &str| {
        timing::first_video(&engine.segment(name).unwrap()).unwrap()
    };
    let first = original.lines().find(|s| s.ends_with(".ts")).unwrap();
    assert_eq!(read(&engine, first), 0);
    *source.0.lock().unwrap() = playlist(100, true);
    let page = engine.playlist().unwrap();
    let names: Vec<_> = page.lines().filter(|s| s.ends_with(".ts")).collect();
    assert_ne!(old, names[N - 1]);
    let check = |engine: &Arc<Engine>, i: usize| {
        assert_eq!(
            read(engine, names[i]),
            expected[i] * timing::HZ / 10,
            "{order:?} start={start} slide={slide} i={i}"
        );
    };
    let engine = source.check_across_slide(engine, order, slide, check, |source, engine| {
        *source.0.lock().unwrap() = playlist(start, true);
        engine.playlist().unwrap();
    });
    assert_eq!(read(&engine, old), expected[N - 1] * timing::HZ / 10);
}

#[test]
fn a_reset_cannot_leave_an_earlier_short_clip_ahead_of_its_successor() {
    // With two short clips the same correction would consume the entire
    // space before the already served reset. Keep both advertised slots.
    for (raw, expected, duration) in [
        ([0, 44, 46, 0], [0, 44, 46, 82], "4"),
        ([0, 43, 45, 0], [0, 40, 42, 44], "0.2"),
    ] {
        for start in 101..=104 {
            for slide in 0..=4 {
                check_slide(
                    raw.map(|t| t * timing::HZ / 10),
                    expected.map(|t| t * timing::HZ / 10),
                    ["4", "0.2", duration, "4"],
                    [0, 3, 1, 2],
                    start,
                    slide,
                );
            }
        }
    }
}

#[test]
fn a_late_correction_cannot_push_a_pending_clip_past_its_successor() {
    let raw = [0, 44, 84, 82].map(|n| n * timing::HZ / 10);
    let expected = [0, 44, 80, 82].map(|n| n * timing::HZ / 10);
    for start in 101..=104 {
        for slide in 0..=4 {
            check_slide(
                raw,
                expected,
                ["4", "4", "0.2", "4"],
                [0, 3, 1, 2],
                start,
                slide,
            );
        }
    }
}

#[test]
fn a_retired_startup_anchor_leaves_room_for_the_next_clock() {
    let raw = [0, 4, 40].map(|t| t * timing::HZ / 10);
    check_spacing(raw, "4", |order| {
        // The first GET from the new encoder fixes its shift. The other
        // clip keeps its observed 3.6 s spacing, whichever arrives first.
        let ticks = match order {
            [0, 2, 1] => [0, 44, 80],
            [0, 1, 2] => [0, 40, 76],
            [1, ..] => [-36, 4, 40],
            _ => [-40, 4, 40],
        };
        ticks.map(|t| t * timing::HZ / 10)
    });
}

#[test]
fn a_startup_reset_can_be_measured_backwards() {
    for spacing in [36, 44] {
        let raw = [200, 200 + spacing, 120].map(|t| t * timing::HZ / 10);
        for order in [[2, 0, 1], [2, 1, 0]] {
            let shift = (4 + 4 * order[1] as i64) * timing::HZ - raw[order[1]];
            let expected = [raw[0] + shift, raw[1] + shift, raw[2]];
            for start in 101..=103 {
                for slide in 0..=order.len() {
                    check_slide(raw, expected, ["4"; _], order, start, slide);
                }
            }
        }
    }
}

fn check_spacing(raw: [i64; 3], middle: &str, expected: impl Fn([usize; 3]) -> [i64; 3]) {
    for order in THREE_GET_ORDERS {
        for start in 101..=103 {
            for slide in 0..=order.len() {
                check_slide(
                    raw,
                    expected(order),
                    ["4", middle, "4"],
                    order,
                    start,
                    slide,
                );
            }
        }
    }
}

#[test]
fn a_reset_cannot_reverse_pending_clips() {
    // A correction in either direction can consume the entire 0.2 s slot.
    // Which clock wins depends on request order, but the order of clips cannot.
    for (raw, durations) in [
        ([0, 40, 0, 44], ["4", "0.2", "4", "4"]),
        ([0, 44, 46, 0], ["4", "0.2", "4", "4"]),
        ([0, 43, 45, 0], ["4", "0.2", "0.2", "4"]),
        ([0, 44, 84, 82], ["4", "4", "0.2", "4"]),
    ] {
        let raw = raw.map(|t| t * timing::HZ / 10);
        for order in four_get_orders() {
            for start in 101..=104 {
                for slide in 0..=order.len() {
                    let times = read_slide(raw, durations, order, start, slide);
                    assert!(
                        times.windows(2).all(|t| delta(t[1], t[0]) > 0),
                        "{order:?} start={start} slide={slide} raw={raw:?} times={times:?}"
                    );
                }
            }
        }
    }
}

fn check_slide<const N: usize>(
    raw: [i64; N],
    expected: [i64; N],
    durations: [&str; N],
    order: [usize; N],
    start: usize,
    slide: usize,
) {
    assert_eq!(
        read_slide(raw, durations, order, start, slide),
        expected.map(|t| t & timing::MASK),
        "{order:?} start={start} slide={slide} raw={raw:?}"
    );
}

fn read_slide<const N: usize>(
    raw: [i64; N],
    durations: [&str; N],
    order: [usize; N],
    start: usize,
    slide: usize,
) -> [i64; N] {
    let playlist = |first| {
        let mut page = format!("#EXT-X-MEDIA-SEQUENCE:{first}\n");
        for n in first..first + N {
            let duration = durations.get(n - 100).copied().unwrap_or("4");
            page.push_str(&format!("#EXTINF:{duration},\n{n}.ts\n"));
        }
        page
    };
    let source = Relinked::with_times(playlist(100), raw);
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
    let page = engine.playlist().unwrap();
    let links: Vec<_> = page.lines().filter(|s| s.ends_with(".ts")).collect();
    let mut times = [None; N];
    let read = |engine: &Arc<Engine>, i: usize| {
        let clip = engine.segment(links[i]).unwrap();
        let time = timing::first_video(&clip).unwrap();
        if let Some(first) = times[i].replace(time) {
            assert_eq!(
                time, first,
                "replay {order:?} start={start} slide={slide} i={i} raw={raw:?}"
            );
        }
    };
    source.check_across_slide(engine, order, slide, read, |source, engine| {
        *source.0.lock().unwrap() = playlist(start);
        engine.playlist().unwrap();
    });
    times.map(Option::unwrap)
}

#[test]
fn a_replacement_can_return_to_the_original_stream_or_continue() {
    // Only clip 101 changes URL. Slide the playlist before, between or
    // after GETs for 101..103, including a replay of an already seen 101.
    for order in THREE_GET_ORDERS {
        for slide in 0..=order.len() {
            for start in 101..=104 {
                for encoder in [
                    "original",
                    "continued",
                    "rounded",
                    "offset",
                    "longer",
                    "shorter",
                ] {
                    for replay in [false, true] {
                        for listed in [false, true] {
                            check_replacement(order, slide, start, encoder, replay, listed);
                        }
                    }
                }
            }
        }
    }
}

fn check_replacement(
    order: [usize; 3],
    slide: usize,
    start: u64,
    encoder: &str,
    replay: bool,
    listed: bool,
) {
    let (source, engine, mut page) = numbered_playlist(4 * timing::HZ);
    // The successor can already have an estimate on the original clock.
    if listed {
        source
            .0
            .lock()
            .unwrap()
            .push_str(&format!("#EXTINF:4,\n{encoder}-102.ts\n"));
        page = engine.playlist().unwrap();
    }
    let read = |engine: &Arc<Engine>, name: &str| {
        timing::first_video(&engine.segment(name).unwrap()).unwrap()
    };
    let mut original = page.lines().filter(|s| s.ends_with(".ts")).skip(1);
    assert_eq!(read(&engine, original.next().unwrap()), 0);
    let old = original.next().unwrap();
    if replay {
        assert_eq!(read(&engine, old), 4 * timing::HZ);
    }
    let page = source.replace_middle(&engine, 100, 103, encoder);
    let names: Vec<_> = page
        .lines()
        .filter(|s| s.ends_with(".ts"))
        .skip(1)
        .collect();
    assert_ne!(old, names[0]);
    if listed {
        assert_eq!(original.next(), Some(names[1]));
    }
    let check = |engine: &Arc<Engine>, i: usize| {
        // The first measured clip anchors the continued encoder. Without
        // 101, a response for 103 must also time 102 backwards.
        let rounding = 4 * timing::HZ / 10;
        let spacing = match (encoder, i, order[0]) {
            (_, 0, _) => 0,
            ("rounded", _, _) => timing::HZ / 25,
            ("offset", _, 0) => rounding,
            ("longer", 1, 2) | ("shorter", 2, 0 | 1) => -rounding,
            ("shorter", 1, 2) | ("longer", 2, 0 | 1) => rounding,
            _ => 0,
        };
        assert_eq!(
            read(engine, names[i]),
            (i as i64 + 1) * 4 * timing::HZ + spacing,
            "{encoder} {order:?} slide={slide} start={start} replay={replay} listed={listed} i={i}"
        );
    };
    let engine = source.check_across_slide(engine, order, slide, check, |source, engine| {
        source.replace_middle(engine, start, start + 2, encoder);
    });
    assert_eq!(read(&engine, old), 4 * timing::HZ);
}

#[test]
fn skipping_a_replacement_cannot_change_its_preserved_time() {
    // The next measured timestamp is one frame later than EXTINF predicts.
    // Both links for 102 must still agree when 103 arrives before either.
    let source = Arc::new(Relinked(
        Mutex::new(
            "#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\n100.ts\n#EXTINF:4,\n101.ts\n\
             #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:16Z\n#EXTINF:4,\n102.ts\n"
                .into(),
        ),
        vec![("101.ts", 4 * timing::HZ + timing::HZ / 25)],
    ));
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
    let page = engine.playlist().unwrap();
    let old = page.lines().last().unwrap();
    let read = |name: &str| timing::first_video(&engine.segment(name).unwrap()).unwrap();
    assert_eq!(read(page.lines().find(|s| s.ends_with(".ts")).unwrap()), 0);
    *source.0.lock().unwrap() =
        "#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\n100.ts\n#EXTINF:4,\n101.ts\n\
        #EXTINF:4,\nhttps://cdn.embedse.com/102.ts\n#EXTINF:4,\n103.ts\n"
            .into();
    let page = engine.playlist().unwrap();
    let names: Vec<_> = page.lines().filter(|s| s.ends_with(".ts")).collect();
    assert_ne!(old, names[2]);
    assert_eq!(read(names[1]), 4 * timing::HZ + timing::HZ / 25);
    read(names[3]);
    assert_eq!(read(old), 8 * timing::HZ);
    assert_eq!(read(names[2]), read(old));
}

#[test]
fn a_new_link_for_the_last_sequence_preserves_the_decoder_clock() {
    let source = Arc::new(Relinked(
        Mutex::new(
            "#EXT-X-MEDIA-SEQUENCE:98\n#EXTINF:4,\n98.ts\n#EXTINF:4,\n99.ts\n\
         #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:08Z\n#EXTINF:4,\n100.ts\n"
                .into(),
        ),
        vec![],
    ));
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
    let page = engine.playlist().unwrap();
    let old = page.lines().last().unwrap();
    let read = |name| timing::first_video(&engine.segment(name).unwrap()).unwrap();
    assert_eq!(read(old), 0);
    *source.0.lock().unwrap() =
        "#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\nhttps://cdn.embedse.com/100.ts\n\
        #EXTINF:4,\n101.ts\n#EXTINF:4,\n102.ts\n"
            .into();
    let page = engine.playlist().unwrap();
    let mut names = page.lines().filter(|s| s.ends_with(".ts"));
    let moved = names.next().unwrap();
    assert_ne!(old, moved);
    assert_eq!(read(names.next().unwrap()), 4 * timing::HZ);
    assert_eq!(read(moved), 0);
    assert_eq!(read(old), 0);
    assert_eq!(read(names.next().unwrap()), 8 * timing::HZ);
}

#[test]
fn a_discontinuity_survives_multiple_slides_before_the_next_read() {
    // The second period's raw clock overlaps the first by three seconds.
    for cut in [1, 2] {
        check_discontinuity(
            cut,
            [0, if cut == 1 { 1 } else { 4 }, 5].map(|t| t * timing::HZ),
            &THREE_GET_ORDERS,
        );
    }
}

#[test]
fn a_new_period_keeps_measured_spacing_across_a_slide() {
    let rounded = 44 * timing::HZ / 10;
    check_discontinuity(1, [0, 0, rounded], &THREE_GET_ORDERS);
    // Both pre-cut clips are still pending when the new period arrives.
    check_discontinuity(2, [0, rounded, timing::HZ], &[[2, 0, 1], [2, 1, 0]]);
}

#[test]
fn a_late_measurement_does_not_move_the_next_encoders_clock() {
    // Both clocks are anchored before the two inner GETs finish. Moving
    // the pending slot across the cut would count rounding from both sides.
    for first in [44, 36] {
        for second in [44, 36] {
            // Even when the measured shifts coincide, a declared cut
            // makes the two sets of rounded durations independent.
            for base in [0, 120 - second] {
                let raw = [0, first, base, base + second].map(|t| t * timing::HZ / 10);
                check_discontinuity(
                    2,
                    raw,
                    &[[0, 3, 1, 2], [0, 3, 2, 1], [3, 0, 1, 2], [3, 0, 2, 1]],
                );
            }
        }
    }
}

#[test]
fn an_independent_clock_does_not_block_rounding_before_the_cut() {
    // A second pending clip before the cut needs the correction from
    // its own encoder even though the last two use another clock.
    for spacing in [44, 36] {
        let raw = [0, spacing, 2 * spacing, 0, spacing].map(|t| t * timing::HZ / 10);
        for [a, b, c] in THREE_GET_ORDERS {
            check_discontinuity(3, raw, &[[0, 4, a + 1, b + 1, c + 1]]);
        }
    }
}

#[test]
fn rounding_after_a_cut_starts_at_the_measured_clip_in_that_period() {
    // 103 may establish the clock before 101. Count both rounded durations
    // back to 101, never the single duration from the previous encoder.
    for spacing in [36, 44] {
        let raw = [0, 0, spacing, 2 * spacing].map(|t| t * timing::HZ / 10);
        for [a, b, c] in THREE_GET_ORDERS {
            let [x, y, z] = [a + 1, b + 1, c + 1];
            check_discontinuity(
                1,
                raw,
                &[[0, x, y, z], [x, 0, y, z], [x, y, 0, z], [x, y, z, 0]],
            );
            // The same clock can arrive late on the other side of a cut.
            check_discontinuity(3, [0, raw[2], raw[3], 0], &[[3, a, b, c]]);
        }
    }
}

#[test]
fn rounding_for_a_retired_clip_includes_newly_listed_durations() {
    // Only 101 and 102 were in the original window. Reading 104 first
    // must also count the duration of 103 when estimating 101.
    for spacing in [44, 36] {
        let raw = [0, 0, spacing, 2 * spacing, 3 * spacing].map(|t| t * timing::HZ / 10);
        for [a, b, c] in THREE_GET_ORDERS {
            let [x, y, z] = [a + 1, b + 1, c + 1];
            for order in [
                [0, 4, x, y, z],
                [0, x, 4, y, z],
                [0, x, y, 4, z],
                [0, x, y, z, 4],
            ] {
                check_cut(1, raw, order, &[(1, 2)], 3);
                check_cut(1, raw, order, &[(1, 1), (1, 2)], 3);
            }
        }
    }
}

#[test]
fn a_retired_clock_survives_the_next_slide_across_a_discontinuity() {
    // 101 measures the new encoder after it retires. The next slide must
    // carry that clock beyond 102 to clips absent from the first playlist.
    for offset in [4, -4] {
        let raw = [0, 0, 40, 80 + offset, 120 + offset].map(|t| t * timing::HZ / 10);
        for [a, b, c] in THREE_GET_ORDERS {
            let order = [0, 1, a + 2, b + 2, c + 2];
            for start in 3..=5 {
                check_cut(1, raw, order, &[(1, 2), (2, start)], 3);
            }
        }
    }
}

fn check_discontinuity<const N: usize>(cut: usize, raw: [i64; N], orders: &[[usize; N]]) {
    for &order in orders {
        for first in 0..=order.len() {
            for second in first..=order.len() {
                check_cut(cut, raw, order, &[(first, 1), (second, 2)], N);
            }
        }
    }
}

fn check_cut<const N: usize>(
    cut: usize,
    raw: [i64; N],
    order: [usize; N],
    slides: &[(usize, usize)],
    width: usize,
) {
    let source = Relinked::with_times(String::new(), raw);
    let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
    #[cfg(feature = "desktop")]
    let mut engine = engine;
    let publish = |engine: &Arc<Engine>, start: usize, names: &mut Vec<String>| {
        let period = usize::from(start >= cut);
        let mut body = format!(
            "#EXT-X-MEDIA-SEQUENCE:{}\n#EXT-X-DISCONTINUITY-SEQUENCE:{period}\n",
            100 + start
        );
        for i in start..start + width {
            if i == cut && i > start {
                body.push_str("#EXT-X-DISCONTINUITY\n");
            }
            body.push_str(&format!("#EXTINF:4,\n{}.ts\n", 100 + i));
        }
        *source.0.lock().unwrap() = body;
        let page = engine.playlist().unwrap();
        let links = page.lines().filter(|s| s.ends_with(".ts"));
        names.extend(links.skip(names.len() - start).map(str::to_owned));
    };
    let mut names = Vec::new();
    publish(&engine, 0, &mut names);
    // The first response in each period establishes that encoder's shift.
    let origin = raw[order[0]] - order[0] as i64 * 4 * timing::HZ;
    let mut shifts = [None; 2];
    for (read, &i) in order.iter().chain(&order).enumerate() {
        for &(after, start) in slides {
            if read == after {
                publish(&engine, start, &mut names);
                #[cfg(feature = "desktop")]
                {
                    engine =
                        Engine::restore(&engine.checkpoint().unwrap(), source.clone()).unwrap();
                }
            }
        }
        let clip = engine.segment(&names[i]).unwrap();
        let shift = *shifts[usize::from(i >= cut)]
            .get_or_insert(origin + i as i64 * 4 * timing::HZ - raw[i]);
        assert_eq!(
            timing::first_video(&clip),
            Some((raw[i] + shift) & timing::MASK),
            "cut={cut} {order:?} slides={slides:?} i={i} read={read} raw={raw:?}"
        );
    }
}

#[test]
fn new_clips_keep_measured_spacing_when_the_cursor_has_slid_out() {
    let frame = timing::HZ / 25;
    for order in [[1, 0], [0, 1]] {
        let source = Arc::new(Relinked(
            Mutex::new("#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\n100.ts\n#EXTINF:4,\n101.ts\n#EXTINF:4,\n102.ts\n".into()),
            vec![("102.ts", 8 * timing::HZ + frame), ("103.ts", 12 * timing::HZ + frame)],
        ));
        let engine = Engine::new(vec![broadcast(PRIMARY, &[])], source.clone());
        let read = |name: &str| timing::first_video(&engine.segment(name).unwrap()).unwrap();
        let page = engine.playlist().unwrap();
        assert_eq!(read(page.lines().find(|s| s.ends_with(".ts")).unwrap()), 0);
        *source.0.lock().unwrap() = "#EXT-X-MEDIA-SEQUENCE:102\n#EXTINF:4,\n102.ts\n#EXTINF:4,\n103.ts\n#EXTINF:4,\n104.ts\n".into();
        let page = engine.playlist().unwrap();
        let names: Vec<_> = page.lines().filter(|s| s.ends_with(".ts")).collect();
        for i in order {
            assert_eq!(read(names[i]), [8, 12][i] * timing::HZ + frame);
        }
    }
}

#[test]
fn changed_links_preserve_the_clock_for_the_cursor_and_outstanding_gets() {
    // The next URL always moves. The current URL and the first GET can each
    // be on either side of the reload.
    for (move_cursor, started) in [(false, true), (true, true), (false, false), (true, false)] {
        let (source, engine, page) = relinked_playlist();
        let mut names = page.lines().rev().filter(|s| s.ends_with(".ts"));
        let pending = names.next().unwrap();
        let old = names.next().unwrap();
        let read = |name| timing::first_video(&engine.segment(name).unwrap()).unwrap();
        if started {
            assert_eq!(read(old), 0);
        }
        let host = if move_cursor {
            "https://cdn.embedse.com/"
        } else {
            ""
        };
        *source.0.lock().unwrap() = format!(
            "#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\n{host}100.ts\n\
             #EXTINF:4,\nhttps://cdn.embedse.com/101.ts\n#EXTINF:4,\n102.ts\n"
        );
        let page = engine.playlist().unwrap();
        let mut names = page.lines().filter(|s| s.ends_with(".ts"));
        let cursor = names.next().unwrap();
        let next = names.next().unwrap();
        assert_eq!(old != cursor, move_cursor);
        assert_ne!(pending, next);
        if !started {
            assert_eq!(read(old), 0);
        }
        assert_eq!(read(pending), 4 * timing::HZ);
        assert_eq!(read(next), 4 * timing::HZ);
        assert_eq!(read(cursor), 0);
        assert_eq!(read(old), 0);
        assert_eq!(read(names.next().unwrap()), 8 * timing::HZ);
    }
}

#[test]
fn a_moved_window_start_keeps_the_clock_after_the_cursor_slides_out() {
    fn first(page: &str) -> &str {
        page.lines().find(|s| s.ends_with(".ts")).unwrap()
    }
    for late in [false, true] {
        let (source, engine, page) = relinked_playlist();
        let read = |name: &str| timing::first_video(&engine.segment(name).unwrap()).unwrap();
        let initial = first(&page);
        if !late {
            assert_eq!(read(initial), 0);
        }
        *source.0.lock().unwrap() = "#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\n100.ts\n\
        #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:12Z\n#EXTINF:4,\n101.ts\n#EXTINF:4,\n102.ts\n"
            .into();
        let middle = engine.playlist().unwrap();
        if late {
            assert_eq!(read(initial), 0);
        }
        let old = middle
            .lines()
            .filter(|s| s.ends_with(".ts"))
            .nth(1)
            .unwrap();
        *source.0.lock().unwrap() =
            "#EXT-X-MEDIA-SEQUENCE:101\n#EXTINF:4,\nhttps://cdn.embedse.com/101.ts\n\
        #EXTINF:4,\n102.ts\n#EXTINF:4,\n103.ts\n"
                .into();
        let page = engine.playlist().unwrap();
        let new = first(&page);
        assert_ne!(old, new);
        let order = if late { [old, new] } else { [new, old] };
        for name in order {
            assert_eq!(read(name), 8 * timing::HZ);
        }
    }
}

#[test]
fn renamed_clips_keep_their_delivered_time_after_sliding_out() {
    let (source, engine, page) = relinked_playlist();
    let read = |name: &str| timing::first_video(&engine.segment(name).unwrap()).unwrap();
    let mut links = page.lines().filter(|s| s.ends_with(".ts"));
    assert_eq!(read(links.next().unwrap()), 0);
    let old = links.next().unwrap();
    assert_eq!(read(old), 4 * timing::HZ);
    read(links.next().unwrap());
    *source.0.lock().unwrap() =
        "#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\nhttps://cdn.embedse.com/100.ts\n\
        #EXTINF:4,\nhttps://cdn.embedse.com/101.ts\n#EXTINF:4,\n102.ts\n"
            .into();
    let page = engine.playlist().unwrap();
    let moved = page.lines().find(|s| s.ends_with(".ts")).unwrap();
    assert_ne!(old, moved);
    *source.0.lock().unwrap() =
        "#EXT-X-MEDIA-SEQUENCE:101\n#EXTINF:4,\nhttps://cdn.embedse.com/101.ts\n\
        #EXTINF:4,\n102.ts\n#EXTINF:4,\n103.ts\n"
            .into();
    engine.playlist().unwrap();
    assert_eq!(read(old), 4 * timing::HZ);
    assert_eq!(read(moved), 4 * timing::HZ);
}

#[test]
fn same_source_pts_reset_is_corrected_and_repeat_reads_are_stable() {
    let (feeds, e) = playing();
    feeds.reset_at.store(101, Ordering::Relaxed);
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
fn a_successful_reload_keeps_the_returned_playlist_available() {
    for cached in [false, true] {
        let (feeds, e) = playing();
        feeds.fail.store(cached, Ordering::Relaxed);
        // A request in progress prevents expiry. A returned playlist, even
        // an unchanged one, must still be usable after the request completes.
        e.state.lock().unwrap().last_access = Some(Instant::now() - interval(17.0 * DURATION));
        let page = e.playlist().unwrap();
        e.expire();
        assert!(e.active(), "cached={cached}");
        feeds.fail.store(false, Ordering::Relaxed);
        assert!(!e.segment(page.lines().last().unwrap()).unwrap().is_empty());
    }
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

#[cfg(feature = "desktop")]
#[test]
fn fast_preview_inherits_the_remaining_mirrors_of_its_group() {
    let (feeds, engine) = playing_with(&[PRIMARY]);
    let preferred = broadcast(
        "https://hs.embedse.com/offline/list.m3u8",
        &[PRIMARY, SECONDARY],
    );
    engine.state.lock().unwrap().peers[0].url.preview =
        Some(Arc::new(preferred.backups[0].clone()));
    let resolved = preferred.url.clone();
    engine.merge_sources(vec![preferred]);
    {
        let state = engine.state.lock().unwrap();
        assert_eq!(state.peers[0].previous, [resolved]);
        assert_eq!(state.peers[0].backups.len(), 1);
    }
    late(&engine, 0.0);
    feeds.fail.store(true, Ordering::Relaxed);
    feeds.backup.store(101, Ordering::Relaxed);
    let page = engine.playlist().unwrap();
    let clip = engine.segment(page.lines().last().unwrap()).unwrap();
    assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
    assert_eq!(engine.status()["sourceCount"], 1);
}

#[cfg(feature = "desktop")]
#[test]
fn merge_sources_keeps_playing_feed_clock_and_late_backups() {
    let (feeds, e) = playing_with(&[PRIMARY]);
    let before = e.status();
    let backup = provider::Backup {
        origin: "https://www.streameast.ga".into(),
        path: "/extra".into(),
        name: "extra".into(),
    };
    let choice = |url: &str| Broadcast {
        name: url.into(),
        url: url.into(),
        backups: vec![backup.clone()],
    };
    // The early feed can be missing from the final list or appear in a
    // different order. Neither case should change the index already in use.
    e.merge_sources(vec![choice(SECONDARY)]);
    e.merge_sources(vec![choice(SECONDARY), choice(PRIMARY), choice(PRIMARY)]);
    assert_eq!(feeds.backup_pages.load(Ordering::Relaxed), 0);
    let resumed = Engine::restore(&e.checkpoint().unwrap(), feeds.clone()).unwrap();
    let after = resumed.status();
    assert_eq!(after["sourceCount"], 2);
    for field in [
        "activeSource",
        "lastSequence",
        "mediaBytes",
        "deliveredBytes",
    ] {
        assert_eq!(after[field], before[field], "{field}");
    }
    let view = {
        let s = resumed.state.lock().unwrap();
        assert_eq!(s.peers[0].url, PRIMARY);
        assert_eq!(s.peers[1].url, SECONDARY);
        for peer in &s.peers {
            assert_eq!(peer.backups.len(), 1);
            assert_eq!(peer.backups.front(), Some(&backup));
        }
        assert!(s.last_media.is_some());
        s.view.clone().unwrap()
    };
    feeds.backup.store(501, Ordering::Relaxed);
    let page = resumed.handoff(0, &view, "playlist").unwrap();
    let clip = resumed.segment(page.lines().last().unwrap()).unwrap();
    assert_eq!(resumed.status()["activeSource"], 2);
    assert_eq!(timing::first_video(&clip), Some(101 * TICKS));
}

#[cfg(feature = "desktop")]
#[test]
fn merge_sources_while_resolving_a_mirror_does_not_repeat_it() {
    #[derive(Default)]
    struct Resolving(Mutex<Option<std::sync::Weak<Engine>>>);
    impl Loader for Resolving {
        fn read(&self, _: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
            unreachable!("unresolved mirrors must not be loaded")
        }
        fn resolve(&self, backup: &provider::Backup) -> Option<provider::PlaylistUrl> {
            let e = self.0.lock().unwrap().take().unwrap().upgrade().unwrap();
            assert!(e.state.try_lock().is_ok());
            e.merge_sources(vec![Broadcast {
                name: "early".into(),
                url: PRIMARY.into(),
                backups: vec![backup.clone()],
            }]);
            None
        }
    }
    let loader = Arc::new(Resolving::default());
    let source = Broadcast {
        name: "early".into(),
        url: PRIMARY.into(),
        backups: vec![provider::Backup {
            origin: "https://www.streameast.ga".into(),
            path: "/extra".into(),
            name: "extra".into(),
        }],
    };
    let e = Engine::new(vec![source], loader.clone());
    *loader.0.lock().unwrap() = Some(Arc::downgrade(&e));
    let _guard = e.reload.lock().unwrap();
    assert!(e.mirror_playlist(0, None).is_none());
    assert!(loader.0.lock().unwrap().is_none());
}

#[cfg(feature = "desktop")]
#[test]
fn checkpoint_preserves_active_cut_cache_and_decoder_clock() {
    let (feeds, e) = playing();
    let old = e.state.lock().unwrap().view.clone().unwrap();
    feeds.backup.store(501, Ordering::Relaxed);
    let body = e.handoff(0, &old, "playlist").unwrap();
    let name = body.lines().last().unwrap();
    let first = e.segment(name).unwrap();
    assert_eq!(timing::first_video(&first), Some(101 * TICKS));
    let before = e.status();
    let data = e.checkpoint().unwrap();
    // The delivered frame and its cache entry share a single binary payload.
    let offset = data.iter().position(|b| *b == b'\n').unwrap() + 1;
    assert_eq!(&data[offset..], packet(501 * TICKS));
    let resumed = Engine::restore(&data, feeds.clone()).unwrap();
    assert!(resumed.active());
    assert!(!resumed.state.lock().unwrap().probing);
    assert_eq!(resumed.segment(name).unwrap(), first);
    assert_eq!(feeds.backup_clips.load(Ordering::Relaxed), 1);
    let after = resumed.status();
    for key in [
        "activeSource",
        "mediaBytes",
        "deliveredBytes",
        "lastSequence",
        "lastHandoffReason",
        "lastAlignment",
        "emergencySwitches",
    ] {
        assert_eq!(after[key], before[key], "{key}");
    }
    assert!(after["estimatedBufferSeconds"].as_f64().unwrap() > 0.0);
    assert!(
        after["lastHandoffSecondsAgo"].as_f64().unwrap()
            >= before["lastHandoffSecondsAgo"].as_f64().unwrap()
    );
    feeds.backup.store(502, Ordering::Relaxed);
    let next = resumed.playlist().unwrap();
    let clip = resumed.segment(next.lines().last().unwrap()).unwrap();
    assert_eq!(timing::first_video(&clip), Some(102 * TICKS));
    assert_eq!(resumed.status()["lastSequence"], 102);
}

#[cfg(feature = "desktop")]
#[test]
fn checkpoint_keeps_mirrors_edits_and_probe_credit_across_repeated_updates() {
    let (feeds, e) = playing();
    let backup = provider::Backup {
        origin: "https://hs.embedse.com".into(),
        path: "/extra".into(),
        name: "extra".into(),
    };
    e.state.lock().unwrap().peers[0]
        .backups
        .push_back(backup.clone());
    let clip = e.buffer.completed().into_values().next().unwrap();
    {
        let mut s = e.state.lock().unwrap();
        let primary = s.view.as_ref().unwrap().edge();
        let alternate = s.peers[1].raw.as_ref().unwrap().edge();
        let proof = alignment::identify(primary, &clip.bytes, alternate, &clip.bytes);
        s.peers[1].evidence = Some(proof);
        s.sample_reserved = s.counters.delivered / 188 * 4;
        s.retired.insert(
            "prior".into(),
            (clip.url.clone(), Instant::now() + interval(TARGET)),
        );
        s.edits.insert("prior".into(), clip.clone());
        s.shifts.insert("prior".into(), TICKS);
    }
    let next = Engine::restore(&e.checkpoint().unwrap(), feeds.clone()).unwrap();
    let resumed = Engine::restore(&next.checkpoint().unwrap(), feeds.clone()).unwrap();
    assert_eq!(
        resumed.state.lock().unwrap().peers[0].backups.pop_front(),
        Some(backup)
    );
    let report = resumed.status();
    assert_eq!(
        report["sampleBytes"],
        report["deliveredBytes"].as_u64().unwrap() / 188 * 4
    );
    assert_eq!(report["alternatives"][0]["state"], "identical");
    feeds.fail.store(true, Ordering::Relaxed);
    let retired = resumed.segment("prior").unwrap();
    assert_eq!(timing::first_video(&retired), Some(101 * TICKS));
}

#[cfg(feature = "desktop")]
#[test]
fn checkpoint_before_playlist_retries_keeps_the_live_position() {
    let (feeds, engine) = playing();
    let snapshot = engine.checkpoint().unwrap();
    let line = snapshot.iter().position(|b| *b == b'\n').unwrap();
    let mut header: Value = serde_json::from_slice(&snapshot[..line]).unwrap();
    assert_eq!(header["schema"], 2);
    header["schema"] = json!(1);
    // A 2.1.0 worker has no refresh diagnostics.
    let counters = header["state"]["counters"].as_object_mut().unwrap();
    assert!(counters.remove("refresh").is_some());
    let mut legacy = serde_json::to_vec(&header).unwrap();
    legacy.extend_from_slice(&snapshot[line..]);
    let restored = Engine::restore(&legacy, feeds).unwrap();
    assert_eq!(restored.status()["playlistRetries"], 0);
    assert_eq!(restored.status()["lastSequence"], 100);
    assert_eq!(restored.status()["activeSource"], 1);
}

#[cfg(feature = "desktop")]
#[test]
fn checkpoint_rejects_repeated_legacy_clip_names() {
    for raw in [false, true] {
        let feeds = Arc::new(Sliding::default());
        let engine = feeds.playing();
        {
            let mut s = engine.state.lock().unwrap();
            let view = if raw {
                s.peers[0].raw.as_mut()
            } else {
                s.view.as_mut()
            }
            .unwrap();
            // Older workers used the URL alone to name unnumbered media.
            let first = view.window.segments[0].name.clone();
            let last = view.window.segments.last_mut().unwrap();
            view.links.remove(&last.name);
            view.body = view.body.replace(&last.name, &first);
            last.name = first;
        }
        assert!(
            Engine::restore(&engine.checkpoint().unwrap(), feeds).is_err(),
            "raw={raw}"
        );
    }
}

#[cfg(feature = "desktop")]
#[test]
fn checkpoint_rejects_busy_mirror_wrong_schema_and_truncated_payload() {
    let (feeds, e) = playing();
    let guard = e.reload.lock().unwrap();
    assert!(e.checkpoint().is_err());
    drop(guard);
    let mut data = e.checkpoint().unwrap();
    assert!(Engine::restore(&data[..data.len() - 1], feeds.clone()).is_err());
    let schema = br#""schema":"#;
    let index = data
        .windows(schema.len())
        .position(|v| v == schema)
        .unwrap()
        + schema.len();
    data[index] = b'0';
    assert!(Engine::restore(&data, feeds).is_err());
}
