//! Opt-in Windows playback smoke test. The fake upstream is in memory, and the
//! only HTTP listener is a new loopback port. No installed add-on is contacted.
#![cfg(all(windows, feature = "desktop"))]

#[path = "support/background.rs"]
mod background;

#[path = "support/mpv.rs"]
mod mpv;

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    fs,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Instant,
};
use streameast::{
    buffer::Loader,
    catalog::SOCKET_TIMEOUT,
    provider::Broadcast,
    schedule::Event,
    server::{Server, Source},
    timing,
};

// One-second keyframe groups keep the test short. The two windows have the
// observed seven vs six segment headroom and unrelated HLS sequence numbers.
const WINDOW: usize = 7;
const FPS: usize = 25;
const BASE: &str = "https://hs.embedse.com/";
const PROBE_URL: &str = "STREAMEAST_MPV_TEST_URL";

fn generate() -> Result<Vec<Vec<u8>>> {
    // Materialize the original timeline and a second one a whole window ahead.
    // FFmpeg supplies genuine timestamps, independent of the code under test.
    let dir = std::env::temp_dir().join(format!("streameast-mpv-{:032x}", rand::random::<u128>()));
    fs::create_dir(&dir)?;
    let result = (|| {
        let count = 4 * WINDOW; // two windows playing, one buffered, one clock offset
        let status = background::command("ffmpeg")
            .current_dir(&dir)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc2=size=192x108:rate={FPS}"),
                "-f",
                "lavfi",
                "-i",
                "sine=sample_rate=48000",
                "-t",
                &count.to_string(),
                "-c:v",
                "libx264",
                "-threads:v",
                "1",
                "-preset",
                "ultrafast",
                "-g",
                &FPS.to_string(),
                "-sc_threshold",
                "0",
                "-c:a",
                "aac",
                "-f",
                "hls",
                "-hls_time",
                "1",
                "-hls_list_size",
                "0",
                "-hls_segment_filename",
                "%d.ts",
                "index.m3u8",
            ])
            .status()?;
        ensure!(status.success(), "FFmpeg fixture generation failed");
        let clips = (0..count)
            .map(|n| fs::read(dir.join(format!("{n}.ts"))))
            .collect::<std::io::Result<Vec<_>>>()?;
        let pts = |n: usize| timing::first_video(&clips[n]).context("missing fixture timestamp");
        ensure!(
            pts(WINDOW)? - pts(0)? == WINDOW as i64 * timing::HZ,
            "bad clock offset"
        );
        Ok(clips)
    })();
    for file in fs::read_dir(&dir)? {
        fs::remove_file(file?.path())?;
    }
    fs::remove_dir(dir)?;
    result
}

struct Fixture {
    clips: Vec<Vec<u8>>,
    start: OnceLock<Instant>,
    primary_started: AtomicBool,
}

impl Source for Fixture {
    fn discover(&self) -> Result<(Vec<String>, Vec<Event>)> {
        Ok((
            vec![],
            vec![Event::new("/test/clocks/", "Fixture", "Test", true)],
        ))
    }

    fn broadcasts(&self, _: &[String], _: &Event) -> Result<Vec<Broadcast>> {
        Ok(["first", "second"]
            .map(|name| Broadcast {
                name: name.into(),
                url: format!("{BASE}{name}/live.m3u8").into(),
                backups: vec![],
            })
            .into())
    }
}

impl Loader for Fixture {
    fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
        let (name, path) = url
            .strip_prefix(BASE)
            .and_then(|p| p.split_once('/'))
            .context("unexpected fixture request")?;
        let second = match name {
            "first" => false,
            "second" => true,
            _ => anyhow::bail!("unknown feed"),
        };
        if path == "live.m3u8" {
            let first = self.start.get_or_init(Instant::now).elapsed().as_secs() as usize;
            let sequence = if second { 2000 } else { 1000 } + first;
            let count = WINDOW - usize::from(second);
            let mut body =
                format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{sequence}\n");
            for n in first..first + count {
                body.push_str(&format!("#EXTINF:1,\n{n}.ts\n"));
            }
            return Ok(body.into_bytes());
        }
        let index = path
            .strip_suffix(".ts")
            .context("unexpected file")?
            .parse::<usize>()?;
        ensure!(second || index < WINDOW, "induced primary outage");
        if second {
            ensure!(
                self.primary_started.load(Ordering::Relaxed),
                "standby before primary startup"
            );
        } else {
            self.primary_started.store(true, Ordering::Relaxed);
        }
        let offset = if second { WINDOW } else { 0 };
        self.clips
            .get(index + offset)
            .cloned()
            .context("fixture exhausted")
    }
}

fn play(port: u16) -> Result<()> {
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(SOCKET_TIMEOUT)
        .build()?;
    let get = |path: &str| -> Result<Value> {
        let bytes = client
            .get(format!("{base}/{path}"))
            .send()?
            .error_for_status()?
            .bytes()?;
        Ok(serde_json::from_slice(&bytes)?)
    };
    let catalog = get("catalog/tv/sports.json")?;
    let id = catalog["metas"][0]["id"]
        .as_str()
        .context("missing fixture")?;
    let selection = get(&format!("stream/tv/{id}.json"))?;
    let streams = selection["streams"]
        .as_array()
        .context("missing selection")?;
    ensure!(
        streams.len() == 1
            && streams[0]["name"] == "Watch Live"
            && streams[0]["description"] == "Fixture",
        "expected one Watch Live selection for Fixture"
    );
    let url = streams[0]["url"].as_str().context("missing playback URL")?;
    ensure!(
        url.starts_with(&format!("{base}/live/")),
        "unexpected player destination"
    );
    // Run libmpv in an isolated process so proxy settings and DLL state are
    // local to the player, leaving the test server's environment unchanged.
    let status = background::command(std::env::current_exe()?)
        .args([
            "--ignored",
            "--nocapture",
            "--exact",
            "independent_source_change_preserves_mpv_clock",
        ])
        .env(PROBE_URL, url)
        .env("NO_PROXY", "127.0.0.1")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("all_proxy")
        .status()?;
    let diagnostics = get("diagnostics.json")?;
    let playback = &diagnostics["playback"][0];
    println!("Rust engine {playback}");
    ensure!(status.success(), "mpv probe failed");
    ensure!(
        playback["activeSource"] == 2 && playback["emergencySwitches"] == 1,
        "expected exactly one cut to source two"
    );
    ensure!(
        playback["liveEdgeErrors"].as_u64().unwrap_or_default() > 0,
        "missing induced outage"
    );
    // A cut straight to the newest clip can pass the clock check by luck
    // when the next playlist arrives just in time. The fixture has a backlog.
    ensure!(
        playback["lastHandoffTailSeconds"]
            .as_f64()
            .is_some_and(|s| s > 0.0),
        "source change discarded the buffered tail"
    );
    ensure!(
        playback["lastHandoffReason"] == "liveEdge"
            && playback["lastHandoffGapSeconds"].is_number()
            && playback["lastHandoffShortfallSeconds"].is_number()
            && playback["unknownSegments"] == 0,
        "incomplete handoff"
    );
    Ok(())
}

#[test]
#[ignore = "Requires Windows Stremio libmpv-2.dll and FFmpeg with libx264"]
fn independent_source_change_preserves_mpv_clock() -> Result<()> {
    if let Ok(url) = std::env::var(PROBE_URL) {
        return mpv::playback(&url);
    }
    let fixture = Arc::new(Fixture {
        clips: generate()?,
        start: OnceLock::new(),
        primary_started: AtomicBool::new(false),
    });
    let server = Server::with_source(0, fixture.clone(), fixture)?;
    ensure!(server.port() != 7000, "reserved for the installed add-on");
    let worker = server.clone();
    let thread = thread::spawn(move || worker.serve());
    let result = play(server.port());
    server.shutdown();
    thread.join().expect("server panicked")?;
    result
}
