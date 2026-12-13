//! Remove a confirmed duplicate prefix from the incoming segment only.
//! Work on local media, without any new upstream requests.
use bytes::Bytes;
use std::time::Instant;

pub(crate) struct Trim {
    pub bytes: Bytes,
    pub seconds: f64,
}

#[cfg(not(target_os = "android"))]
pub(crate) fn trim(
    previous: &[u8],
    incoming: &[u8],
    duration: f64,
    until: Instant,
) -> Option<Trim> {
    use crate::{
        fingerprint::{boundary_overlap, decoder::run},
        media, timing,
    };
    use serde_json::Value;

    let start = timing::first_video(incoming)?;
    let seconds = boundary_overlap(previous, incoming)?;
    if !(seconds > 0.0 && seconds < duration) || Instant::now() >= until {
        return None;
    }

    // Keep the codec transition the same as an ordinary H.264/AAC cut.
    // Other formats retain the original media and discontinuity.
    let probe = run(
        "ffprobe",
        &[
            "-show_entries",
            "stream=codec_name,codec_type",
            "-of",
            "json",
            "pipe:0",
        ],
        incoming,
    )?;
    let info: Value = serde_json::from_slice(&probe.stdout).ok()?;
    let streams = info["streams"].as_array()?;
    let is = |kind: &str, codec: &str| {
        streams
            .iter()
            .find(|s| s["codec_type"] == kind)
            .is_some_and(|s| s["codec_name"] == codec)
    };
    if !is("video", "h264") || !is("audio", "aac") || Instant::now() >= until {
        return None;
    }

    // Seek on the input video clock, not the container's possibly earlier
    // audio start. An arbitrary slice of a GOP cannot be decoded on its own.
    let skip = (seconds * timing::HZ as f64).round() as i64;
    let cut = start + skip;
    if cut > timing::MASK {
        return None;
    }
    let at = format!("{:.9}", cut as f64 / timing::HZ as f64);
    let encoded = run(
        "ffmpeg",
        &[
            "-nostdin",
            "-xerror",
            "-abort_on",
            "empty_output_stream",
            "-copyts",
            "-i",
            "pipe:0",
            "-ss",
            &at,
            "-map",
            "0:v:0",
            "-map",
            "0:a:0",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-c:a",
            "copy",
            "-muxdelay",
            "0",
            "-f",
            "mpegts",
            "pipe:1",
        ],
        incoming,
    )?;
    let mut data = media::transport_stream(encoded.stdout).ok()?;
    // Anchor the shortened clip on the original clock so the player's shift
    // remains correct for the next, untouched segment as well.
    let origin = timing::first_video(&data)?;
    if !timing::translate(&mut data, cut - origin) {
        return None;
    }
    Some(Trim {
        bytes: data.into(),
        seconds,
    })
}

#[cfg(target_os = "android")]
pub(crate) fn trim(_: &[u8], _: &[u8], _: f64, _: Instant) -> Option<Trim> {
    None
}
