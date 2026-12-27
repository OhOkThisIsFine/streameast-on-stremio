//! An outage occurs after scene time 4s or 5s. The other feed begins at 3s with
//! independent transport timestamps, a smaller picture and lower audio bitrate.
#![cfg(not(target_os = "android"))]

#[path = "support/background.rs"]
mod background;

use anyhow::{Context, Result, bail, ensure};
use std::{
    fmt::Write,
    io::Write as _,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
};
use streameast::{buffer::Loader, engine::Engine, provider::Broadcast, timeline, timing};

fn clip(start: u64, duration: i64, width: u64, bitrate: &str) -> Result<Vec<u8>> {
    let generated = background::command("ffmpeg")
        .args([
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=30",
            "-f",
            "lavfi",
            "-i",
            "aevalsrc=sin(2*PI*(300+20*t)*t)*(0.4+0.2*sin(t*t*5)):s=48000",
            "-ss",
            &start.to_string(),
            "-t",
            &duration.to_string(),
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-vf",
            &format!("scale={width}:-2"),
            "-af",
            &format!("atrim=end={}", start + 4),
            "-c:a",
            "aac",
            "-b:a",
            bitrate,
            "-f",
            "mpegts",
            "pipe:1",
        ])
        .output()?;
    ensure!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    Ok(generated.stdout)
}

fn pipe(program: &str, args: &[&str], data: &[u8]) -> Result<Vec<u8>> {
    let mut child = background::command(program)
        .args(["-v", "error", "-f", "mpegts"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().context("missing input pipe")?;
    let output = thread::scope(|scope| -> Result<_> {
        let sender = scope.spawn(move || input.write_all(data));
        let result = child.wait_with_output()?;
        let sent = sender.join().unwrap();
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        sent?;
        Ok(result)
    })?;
    Ok(output.stdout)
}

fn frames(data: &[u8]) -> Result<Vec<u8>> {
    pipe(
        "ffmpeg",
        &[
            "-nostdin",
            "-xerror",
            "-i",
            "pipe:0",
            "-map",
            "0:v:0",
            "-vf",
            "setpts=PTS-STARTPTS",
            "-pix_fmt",
            "gray",
            "-f",
            "rawvideo",
            "pipe:1",
        ],
        data,
    )
}

#[derive(serde::Deserialize, PartialEq, Debug)]
struct Packet {
    pts: i64,
    duration: i64,
    data_hash: String,
}

fn audio(data: &[u8]) -> Result<Vec<Packet>> {
    #[derive(serde::Deserialize)]
    struct Report {
        packets: Vec<Packet>,
    }
    let output = pipe(
        "ffprobe",
        &[
            "-select_streams",
            "a:0",
            "-show_packets",
            "-show_data_hash",
            "sha256",
            "-show_entries",
            "packet=pts,duration,data_hash",
            "-of",
            "json",
            "pipe:0",
        ],
        data,
    )?;
    Ok(serde_json::from_slice::<Report>(&output)?.packets)
}

struct Feeds {
    duration: i64,
    original: Vec<u8>,
    overlap: Vec<u8>,
    following: Vec<u8>,
    backup_start: AtomicUsize,
    overlap_reads: AtomicUsize,
}

impl Loader for Feeds {
    fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
        let (source, file) = url
            .strip_prefix("https://hs.embedse.com/")
            .and_then(|s| s.split_once('/'))
            .context("unexpected fixture URL")?;
        if file == "list.m3u8" {
            let range = match source {
                "first" => 100..=105,
                "second" => match self.backup_start.load(Ordering::Relaxed) {
                    500 => 500..=502,
                    first => first..=503,
                },
                _ => bail!("unexpected source"),
            };
            let duration = if source == "first" { self.duration } else { 4 };
            let mut body = format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:{duration}\n#EXT-X-MEDIA-SEQUENCE:{}\n",
                range.start()
            );
            for n in range {
                // With different clip lengths, locate the cut by scene time
                // so both fixtures exercise the same pair of media files.
                if self.duration != 4 && matches!(n, 104 | 502 | 503) {
                    let time = match n {
                        104 => 0,
                        502 => 3,
                        _ => 7,
                    };
                    writeln!(body, "#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:0{time}Z")?;
                }
                writeln!(body, "#EXTINF:{duration},\n{n}.ts")?;
            }
            return Ok(body.into_bytes());
        }
        let n = file
            .strip_suffix(".ts")
            .context("not a fixture segment")?
            .parse::<i64>()?;
        match (source, n) {
            ("first", 100..=104) => {
                let mut data = self.original.clone();
                ensure!(timing::translate(
                    &mut data,
                    (n - 100) * self.duration * timing::HZ
                ));
                Ok(data)
            }
            ("first", 105) => bail!("induced player segment failure"),
            ("second", 502) => {
                self.overlap_reads.fetch_add(1, Ordering::Relaxed);
                Ok(self.overlap.clone())
            }
            ("second", 503) => Ok(self.following.clone()),
            _ => bail!("unexpected segment {url}"),
        }
    }
}

#[test]
#[ignore = "requires FFmpeg and FFprobe with libx264"]
fn one_second_replay_is_removed_from_both_tracks() -> Result<()> {
    check_cut(4)
}

#[test]
#[ignore = "requires FFmpeg and FFprobe with libx264"]
fn outgoing_picture_continues_one_second_past_audio() -> Result<()> {
    check_cut(5)
}

fn check_cut(duration: i64) -> Result<()> {
    let overlap = duration - 3;
    let remaining = 4 - overlap;
    let mut following = clip(7, 4, 160, "48k")?;
    ensure!(timing::translate(&mut following, 4 * timing::HZ));
    let feeds = Arc::new(Feeds {
        duration,
        original: clip(0, duration, 320, "96k")?,
        overlap: clip(3, 4, 160, "48k")?,
        following,
        backup_start: 500.into(),
        overlap_reads: 0.into(),
    });
    let sources = ["first", "second"].map(|name| Broadcast {
        name: name.into(),
        url: format!("https://hs.embedse.com/{name}/list.m3u8").into(),
        backups: vec![],
    });
    let engine = Engine::new(sources.into(), feeds.clone());
    let playlist = || timeline::parse(&engine.playlist()?)?.context("missing media playlist");
    let old = playlist()?;
    assert_eq!(engine.status()["activeSource"], 1);
    // Buffer four deliveries before forcing a failed player request. The cut
    // should use the live edge of the replacement without an optional sample.
    for item in &old.segments[1..4] {
        engine.segment(&item.name)?;
    }
    let before = engine.segment(&old.segments[4].name)?;
    assert!(engine.segment(&old.segments[5].name).is_err());

    let cut = playlist()?;
    assert_eq!(engine.status()["activeSource"], 2);
    assert_eq!(engine.status()["overlapTrims"], 1, "{}", engine.status());
    assert_eq!(engine.status()["lastOverlapTrimSeconds"], overlap as f64);
    assert_eq!(engine.status()["lastAlignment"], "trimmed");
    assert_eq!(engine.status()["sampleBytes"], 0);
    assert_eq!(cut.segments.len(), 1);
    let first = &cut.segments[0];
    assert_eq!(first.sequence, Some(106));
    assert_eq!(first.duration, remaining as f64);
    let trimmed = engine.segment(&first.name)?;
    assert_eq!(trimmed, engine.segment(&first.name)?);
    feeds.backup_start.store(501, Ordering::Relaxed);
    let next = playlist()?;
    assert_eq!(next.segments[0], *first);
    assert_eq!(next.segments[1].sequence, Some(107));
    assert_eq!(next.segments[1].duration, 4.0);
    let following = engine.segment(&next.segments[1].name)?;
    assert_eq!(trimmed, engine.segment(&first.name)?);
    feeds.backup_start.store(503, Ordering::Relaxed);
    assert_eq!(playlist()?.segments, next.segments[1..]);
    assert_eq!(trimmed, engine.segment(&first.name)?);
    assert_eq!(feeds.overlap_reads.load(Ordering::Relaxed), 1);

    let pts = |data: &[u8]| timing::first_video(data).context("missing video timestamp");
    assert_eq!(pts(&trimmed)? - pts(&before)?, duration * timing::HZ);
    assert_eq!(pts(&following)? - pts(&trimmed)?, remaining * timing::HZ);
    // Retiming alone can conceal a replay. Check the decoded picture at the
    // actual edit, then verify every copied AAC packet on its own frame grid.
    const FRAME: usize = 160 * 90;
    let original = frames(&feeds.overlap)?;
    let output = frames(&trimmed)?;
    assert_eq!(frames(&before)?.len(), duration as usize * 30 * 320 * 180);
    assert_eq!(output.len(), remaining as usize * 30 * FRAME);
    let nearest = original
        .as_chunks::<FRAME>()
        .0
        .iter()
        .enumerate()
        .min_by_key(|(_, frame)| {
            frame
                .iter()
                .zip(&output[..FRAME])
                .map(|(a, b)| u32::from(a.abs_diff(*b)))
                .sum::<u32>()
        })
        .unwrap()
        .0;
    assert_eq!(nearest, overlap as usize * 30);
    let cut = pts(&feeds.overlap)? + overlap * timing::HZ;
    let mut expected = audio(&feeds.overlap)?;
    expected.retain(|p| p.pts >= cut);
    assert!(!expected.is_empty());
    let shift = pts(&trimmed)? - cut;
    for p in &mut expected {
        p.pts += shift;
    }
    assert_eq!(audio(&trimmed)?, expected);
    Ok(())
}
