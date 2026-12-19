//! Optional local audio and motion comparisons for nonidentical media.
//! The engine controls sampling. These functions never download media.

const HZ: usize = 10;
const SIDE: usize = 8;
const PIXELS: usize = SIDE * SIDE;
// The two-second overlap fixture measured a minimum
// positive correlation of 0.9670 across two versions of FFmpeg.
const MIN_OVERLAP: usize = 2 * HZ;
const MIN_CORRELATION: f64 = 0.96;

#[derive(Clone)]
pub struct Sample {
    pub video_codec: String,
    pub audio_codec: String,
    pub bitrate: u64,
    pub start: f64,
    duration: f64,
    keyframe: bool,
    video_config: [serde_json::Value; 2],
    audio_config: [serde_json::Value; 4],
    audio_timing: (f64, f64),
    sound: Vec<f64>,
    motion: Vec<i16>,
}

#[derive(Debug, PartialEq, Default)]
pub struct Match {
    pub same_content: bool,
    pub offset: f64,
    pub compatible: bool,
}

#[cfg(not(target_os = "android"))]
pub(crate) mod decoder {
    use super::*;
    use serde_json::Value;
    use std::{
        env,
        io::Write,
        process::{Command, Output, Stdio},
        thread,
    };

    const RATE: usize = 8000;
    const HOP: usize = RATE / HZ;

    pub(super) fn command(name: &str) -> Option<Command> {
        let exe = format!("{name}{}", env::consts::EXE_SUFFIX);
        let current = env::current_dir().ok()?.canonicalize().ok()?;
        let path = env::var_os("PATH").unwrap_or_default();
        let folders = env::split_paths(&path);
        #[cfg(windows)]
        let folders = folders.chain(
            env::var_os("LOCALAPPDATA")
                .map(|p| std::path::PathBuf::from(p).join("Programs/Stremio")),
        );
        let tool = folders
            .filter(|p| p.is_absolute())
            .map(|p| p.join(&exe))
            .filter(|p| p.is_file())
            .filter_map(|p| p.canonicalize().ok())
            .find(|p| p.parent() != Some(&current))?;
        let mut command = Command::new(tool);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command.stdin(Stdio::null());
        Some(command)
    }

    pub(crate) fn run(name: &str, args: &[&str], data: &[u8]) -> Option<Output> {
        let mut child = command(name)?
            .args(["-v", "quiet", "-protocol_whitelist", "pipe", "-f", "mpegts"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        // Drain both outputs while writing the TS. Synchronous writes before
        // reading can deadlock once either output fills its pipe.
        thread::scope(|scope| {
            let mut input = child.stdin.take().expect("piped input");
            let Ok(writer) =
                thread::Builder::new().spawn_scoped(scope, move || input.write_all(data))
            else {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            };
            let result = child.wait_with_output();
            writer.join().ok()?.ok()?;
            result.ok().filter(|out| out.status.success())
        })
    }

    fn timing(stream: &Value, packets: &[Value]) -> Option<(f64, f64, bool)> {
        let index = stream["index"].as_u64()?;
        let (num, den) = stream["time_base"].as_str()?.split_once('/')?;
        let scale = num.parse::<f64>().ok()? / den.parse::<f64>().ok()?;
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        let mut entries = packets
            .iter()
            .filter(|p| p["stream_index"].as_u64() == Some(index))
            .peekable();
        let first = entries.peek()?;
        let start = first["pts"].as_i64()?;
        let keyframe = first["flags"].as_str()?.contains('K');
        let mut end = start;
        for packet in entries {
            end = end.max(
                packet["pts"]
                    .as_i64()?
                    .checked_add(packet["duration"].as_i64()?)?,
            );
        }
        let duration = end.checked_sub(start)? as f64 * scale;
        (duration > 0.0).then_some((start as f64 * scale, duration, keyframe))
    }

    pub(super) fn decode(data: &[u8]) -> Option<Sample> {
        let fields = "stream=index,codec_type,codec_name,height,sample_rate,channels,channel_layout,profile,pix_fmt,time_base:packet=stream_index,pts,duration,flags";
        let probe = run(
            "ffprobe",
            &[
                "-show_packets",
                "-show_entries",
                fields,
                "-of",
                "json",
                "pipe:0",
            ],
            data,
        )?;
        let info: Value = serde_json::from_slice(&probe.stdout).ok()?;
        let streams = info["streams"].as_array()?;
        let packets = info["packets"].as_array()?;
        let video = streams.iter().find(|s| s["codec_type"] == "video")?;
        let audio = streams.iter().find(|s| s["codec_type"] == "audio")?;
        let (start, duration, keyframe) = timing(video, packets)?;
        let (audio_start, audio_duration, _) = timing(audio, packets)?;
        video["height"].as_u64()?;
        audio["sample_rate"].as_str()?;
        audio["channels"].as_u64()?;
        let Signals { motion, pcm } = signals(data)?;
        let sound = pcm
            .as_chunks::<HOP>()
            .0
            .iter()
            .map(|chunk| chunk.iter().map(|s| f64::from(s.unsigned_abs())).sum())
            .collect();
        Some(Sample {
            video_codec: video["codec_name"].as_str()?.into(),
            audio_codec: audio["codec_name"].as_str()?.into(),
            bitrate: (data.len() as f64 * 8.0 / duration).round_ties_even() as u64,
            start,
            duration,
            keyframe,
            video_config: ["profile", "pix_fmt"].map(|k| video[k].clone()),
            audio_config: ["sample_rate", "channels", "channel_layout", "profile"]
                .map(|k| audio[k].clone()),
            audio_timing: (audio_start, audio_duration),
            sound,
            motion,
        })
    }

    struct Signals {
        motion: Vec<i16>,
        pcm: Vec<i16>,
    }

    fn signals(data: &[u8]) -> Option<Signals> {
        // Logging is disabled. Each time step holds one thumbnail on stdout
        // and one hop of signed, little-endian PCM on stderr.
        let filter = format!("fps={HZ},scale={SIDE}:{SIDE}:flags=area,format=gray");
        let output = run(
            "ffmpeg",
            &[
                "-nostdin",
                "-xerror",
                "-i",
                "pipe:0",
                "-map",
                "0:v:0",
                "-vf",
                &filter,
                "-f",
                "rawvideo",
                "pipe:1",
                "-map",
                "0:a:0",
                "-ac",
                "1",
                "-ar",
                &RATE.to_string(),
                "-f",
                "s16le",
                "pipe:2",
            ],
            data,
        )?;
        // Keep the actual video tail even when the audio track ends first.
        // Only complete bins shared with the picture participate in audio comparisons.
        let picture = &output.stdout;
        let frames = (picture.len() / PIXELS).min(output.stderr.len() / (2 * HOP));
        let motion = picture
            .iter()
            .zip(picture.iter().skip(PIXELS))
            .map(|(&a, &b)| i16::from(b) - i16::from(a))
            .collect();
        let pcm = output.stderr[..frames * 2 * HOP]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&s| i16::from_le_bytes(s))
            .collect();
        Some(Signals { motion, pcm })
    }

    fn repeats(signal: &[i16], step: usize) -> bool {
        // A repeating pattern has at least two cycles in the matched span.
        (1..=signal.len() / step / 2).any(|i| {
            let delay = i * step;
            correlated(&signal[..signal.len() - delay], &signal[delay..])
        })
    }

    fn same_waveform(a: &[i16], b: &[i16]) -> bool {
        // AAC packet boundaries need not coincide with video frames. Check
        // PCM shifts only within the motion match's half-bin uncertainty.
        let margin = HOP / 2;
        let core = &b[margin..b.len() - margin];
        correlated(a, b) || a.windows(core.len()).any(|part| correlated(part, core))
    }

    // The one-second boundary fixture measures 0.998 motion and 0.984 PCM
    // correlation. The ten audio energy bins alone only reached 0.933.
    fn overlap(a: &Signals, b: &Signals) -> Option<f64> {
        let outgoing = a.motion.len() / PIXELS + 1;
        let limit = outgoing.min(b.motion.len() / PIXELS + 1);
        let mut found = None;
        for frames in HZ..=limit {
            let pixels = (frames - 1) * PIXELS;
            let x = &a.motion[a.motion.len() - pixels..];
            let y = &b.motion[..pixels];
            if !active(x) || !active(y) || !correlated(x, y) {
                continue;
            }
            // Anchor both comparisons to the video cut. A shorter audio
            // track can confirm the overlap but must not shorten the edit.
            let Some(audio) = a.pcm.get((outgoing - frames) * HOP..) else {
                continue;
            };
            let samples = audio.len().min(b.pcm.len());
            if samples < HZ * HOP {
                continue;
            }
            let u = &audio[..samples];
            let v = &b.pcm[..samples];
            if !same_waveform(u, v) {
                continue;
            }
            if frames == limit
                || found.replace(frames).is_some()
                || repeats(x, PIXELS)
                || repeats(y, PIXELS)
                || repeats(u, HOP)
                || repeats(v, HOP)
            {
                return None;
            }
        }
        found.map(|frames| frames as f64 / HZ as f64)
    }

    pub(super) fn boundary(outgoing: &[u8], incoming: &[u8]) -> Option<f64> {
        thread::scope(|scope| {
            let old = thread::Builder::new()
                .spawn_scoped(scope, || signals(outgoing))
                .ok()?;
            let new = signals(incoming);
            overlap(&old.join().ok()??, &new?)
        })
    }

    #[test]
    fn looping_picture_and_sound_have_no_unique_cut() {
        let cycle = |width| {
            (0..HZ)
                .flat_map(|i| std::iter::repeat_n(i as i16, width))
                .collect::<Vec<_>>()
        };
        let repeated = Signals {
            pcm: cycle(HOP).repeat(3),
            motion: cycle(PIXELS).repeat(3)[..(3 * HZ - 1) * PIXELS].to_vec(),
        };
        assert_eq!(overlap(&repeated, &repeated), None);
    }
}

/// Find a unique repeated suffix and prefix. This cannot authorize replacing
/// a segment on the original timeline, which requires the full compare path.
#[cfg(not(target_os = "android"))]
pub(crate) fn boundary_overlap(outgoing: &[u8], incoming: &[u8]) -> Option<f64> {
    if !valid_ts(outgoing) || !valid_ts(incoming) {
        return None;
    }
    decoder::boundary(outgoing, incoming)
}

fn valid_ts(data: &[u8]) -> bool {
    !data.is_empty()
        && data.len().is_multiple_of(188)
        && data.iter().step_by(188).all(|&b| b == 0x47)
}

pub fn inspect(data: &[u8]) -> Option<Sample> {
    if !valid_ts(data) {
        return None;
    }
    #[cfg(not(target_os = "android"))]
    {
        decoder::decode(data)
    }
    #[cfg(target_os = "android")]
    {
        None
    }
}

fn correlated<T: Copy + Into<f64>>(a: &[T], b: &[T]) -> bool {
    let mean = |v: &[T]| v.iter().map(|&x| x.into()).sum::<f64>() / v.len() as f64;
    let (avg_a, avg_b) = (mean(a), mean(b));
    let (mut xx, mut yy, mut xy) = (0.0, 0.0, 0.0);
    for (&x, &y) in a.iter().zip(b) {
        let (x, y) = (x.into() - avg_a, y.into() - avg_b);
        xx += x * x;
        yy += y * y;
        xy += x * y;
    }
    xx > 0.0 && yy > 0.0 && xy >= MIN_CORRELATION * (xx * yy).sqrt()
}

fn active(motion: &[i16]) -> bool {
    // The median of per-frame absolute motion must exceed zero. A static
    // image with one encoder transient cannot establish a match.
    let changed = motion
        .as_chunks::<PIXELS>()
        .0
        .iter()
        .filter(|f| f.iter().any(|&v| v != 0))
        .count();
    2 * changed >= motion.len() / PIXELS
}

/// Positive offset means the alternate begins later in the same content.
pub fn compare(primary: &Sample, other: &Sample) -> Match {
    let (na, nb) = (primary.sound.len(), other.sound.len());
    if na.min(nb) < MIN_OVERLAP {
        return Match::default();
    }
    let mut found = None;
    for lag in -((nb - MIN_OVERLAP) as isize)..=(na - MIN_OVERLAP) as isize {
        let (i, j) = (lag.max(0) as usize, (-lag).max(0) as usize);
        let n = (na - i).min(nb - j);
        if !correlated(&primary.sound[i..i + n], &other.sound[j..j + n]) {
            continue;
        }
        let x = &primary.motion[i * PIXELS..(i + n - 1) * PIXELS];
        let y = &other.motion[j * PIXELS..(j + n - 1) * PIXELS];
        if !active(x) || !active(y) || !correlated(x, y) {
            continue;
        }
        if found.replace(lag).is_some() {
            // More than one peak leaves the offset ambiguous.
            return Match::default();
        }
    }
    let Some(lag) = found else {
        return Match::default();
    };
    let compatible = lag == 0
        && primary.keyframe
        && other.keyframe
        && primary.start == other.start
        && primary.duration == other.duration
        && primary.video_codec == other.video_codec
        && primary.video_config == other.video_config
        && primary.audio_codec == other.audio_codec
        && primary.audio_config == other.audio_config
        && primary.audio_timing == other.audio_timing;
    Match {
        same_content: true,
        offset: lag as f64 / HZ as f64,
        compatible,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_packets_and_constant_or_transient_signals_do_not_match() {
        assert!(inspect(&[]).is_none());
        assert!(inspect(&[0; 188]).is_none());
        #[cfg(not(target_os = "android"))]
        assert!(boundary_overlap(&[], &[0; 188]).is_none());
        assert!(!correlated(&[1.0; MIN_OVERLAP], &[1.0; MIN_OVERLAP]));
        let mut transient = vec![0; PIXELS * MIN_OVERLAP];
        transient[0] = 1;
        assert!(!active(&transient));
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn generated_transport_clips_detect_downscaling_shifts_and_incompatible_content() {
        let (Some(mut ffmpeg), Some(_)) = (decoder::command("ffmpeg"), decoder::command("ffprobe"))
        else {
            return;
        };
        let encoders = ffmpeg.args(["-hide_banner", "-encoders"]).output().unwrap();
        if !String::from_utf8_lossy(&encoders.stdout).contains("libx264 ") {
            return;
        }
        let clip = |shift: &str, width: &str, rate: &str, audio: &str| {
            let output = decoder::command("ffmpeg")
                .unwrap()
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
                    audio,
                    "-ss",
                    shift,
                    "-t",
                    "4",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-vf",
                    &format!("scale={width}:-2"),
                    "-c:a",
                    "aac",
                    "-b:a",
                    rate,
                    "-f",
                    "mpegts",
                    "pipe:1",
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        };
        let chirp = "aevalsrc=sin(2*PI*(300+20*t)*t)*(0.4+0.2*sin(t*t*5)):s=48000";
        let original = clip("0", "320", "96k", chirp);
        let base = inspect(&original).unwrap();
        let lower_rate = clip("0", "160", "48k", chirp);
        let mut lower = inspect(&lower_rate).unwrap();
        assert!(lower.bitrate < base.bitrate);
        assert!(compare(&base, &lower).compatible);
        lower.keyframe = false;
        assert_eq!(
            compare(&base, &lower),
            Match {
                same_content: true,
                compatible: false,
                offset: 0.0
            }
        );
        let shifted = inspect(&clip("2", "160", "48k", chirp)).unwrap();
        assert_eq!(
            compare(&base, &shifted),
            Match {
                same_content: true,
                offset: 2.0,
                compatible: false
            }
        );
        assert_eq!(compare(&shifted, &base).offset, -2.0);
        let unrelated = inspect(&clip("0", "320", "96k", "anoisesrc=r=48000:seed=42")).unwrap();
        assert!(!compare(&base, &unrelated).same_content);

        let mut incoming = clip("3", "160", "48k", chirp);
        assert!(crate::timing::translate(
            &mut incoming,
            9 * crate::timing::HZ
        ));
        assert!(!compare(&base, &inspect(&incoming).unwrap()).same_content);
        assert_eq!(boundary_overlap(&original, &incoming), Some(1.0));
        let delayed = clip("3", "160", "48k", &format!("{chirp},adelay=21:all=1"));
        assert_eq!(boundary_overlap(&original, &delayed), Some(1.0));
        assert_eq!(boundary_overlap(&incoming, &original), None);
        assert_eq!(boundary_overlap(&original, &lower_rate), None);
        let wrong_audio = clip("3", "160", "48k", "anoisesrc=r=48000:seed=42");
        assert_eq!(boundary_overlap(&original, &wrong_audio), None);
        let too_short = clip("3.5", "160", "48k", chirp);
        assert_eq!(boundary_overlap(&original, &too_short), None);
    }
}
