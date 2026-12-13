"""Local audio/video fingerprints for occasional comparisons of transport packets."""

import json
import os
import shutil
import subprocess
from array import array
from dataclasses import dataclass, field
from fractions import Fraction
from pathlib import Path
from statistics import StatisticsError, correlation, median

# Standard 8x8 thumbnail, 100 ms loudness hops and narrowband mono PCM.
_HZ = 10
_SIDE = 8
_PIXELS = _SIDE * _SIDE
_RATE = 8000
_INPUT = ["-protocol_whitelist", "pipe", "-f", "mpegts"]


@dataclass(frozen=True)
class Sample:
    video_codec: str
    audio_codec: str
    height: int
    bitrate: int
    start: float
    duration: float
    keyframe: bool
    audio_config: tuple = ()
    picture: bytes = field(default=b"", repr=False)
    sound: tuple[int, ...] = field(default=(), repr=False)
    video_config: tuple = ()


@dataclass(frozen=True)
class Match:
    same_content: bool
    offset: float
    compatible: bool


def _tool(name: str) -> str:
    path = shutil.which(name)
    if path and Path(path).is_absolute() and Path(path).resolve().parent != Path.cwd():
        return str(Path(path).resolve())
    bundled = Path.home() / "AppData/Local/Programs/Stremio" / (name + ".exe")
    if os.name == "nt" and bundled.is_file():
        return str(bundled)
    raise FileNotFoundError(name)


def _run(name: str, args: list[str], data: bytes):
    return subprocess.run(
        [_tool(name), "-v", "quiet", *_INPUT, *args],
        input=data, capture_output=True, check=True,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )


def inspect(data: bytes) -> Sample | None:
    """Analyze one decoded TS segment in memory. Missing tools disable comparisons."""
    if not data or len(data) % 188 or data[::188].strip(b"\x47"):
        return None
    try:
        return _inspect(data)
    except (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError,
            StopIteration, IndexError, ArithmeticError):
        return None


def _inspect(data: bytes) -> Sample:
    fields = ("stream=index,codec_type,codec_name,height,sample_rate,channels,channel_layout,profile,pix_fmt,time_base"
              ":packet=stream_index,pts,duration,flags")
    info = json.loads(_run("ffprobe", ["-show_packets", "-show_entries", fields,
                                      "-of", "json", "pipe:0"], data).stdout)
    video = next(s for s in info["streams"] if s["codec_type"] == "video")
    audio = next(s for s in info["streams"] if s["codec_type"] == "audio")

    def timing(stream: dict) -> tuple[float, float, bool]:
        packets = [p for p in info["packets"] if p["stream_index"] == stream["index"]]
        timebase = Fraction(stream["time_base"])
        start = packets[0]["pts"]
        end = max(p["pts"] + p["duration"] for p in packets)
        return float(start * timebase), float((end - start) * timebase), "K" in packets[0]["flags"]

    start, duration, keyframe = timing(video)
    if duration <= 0:
        raise ValueError("No video")
    audio_start, audio_duration, _ = timing(audio)
    config = (audio["sample_rate"], audio["channels"], audio.get("channel_layout"),
              audio.get("profile"), audio_start, audio_duration)
    # stdout holds thumbnails, stderr is reserved for raw audio. Logging is off.
    result = _run("ffmpeg", [
        "-nostdin", "-xerror", "-i", "pipe:0", "-map", "0:v:0", "-vf",
        f"fps={_HZ},scale={_SIDE}:{_SIDE}:flags=area,format=gray", "-f", "rawvideo", "pipe:1",
        "-map", "0:a:0", "-ac", "1", "-ar", str(_RATE), "-f", "s16le", "pipe:2",
    ], data)
    pcm = array("h", result.stderr)
    hop = _RATE // _HZ
    frames = min(len(result.stdout) // _PIXELS, len(pcm) // hop)
    sound = tuple(sum(map(abs, pcm[i:i + hop])) for i in range(0, frames * hop, hop))
    return Sample(video["codec_name"], audio["codec_name"], video["height"],
                  round(len(data) * 8 / duration), start, duration, keyframe,
                  config, result.stdout[:frames * _PIXELS], sound, (video.get("profile"), video.get("pix_fmt")))


# Measured by the shifted, downscaled fixture in test_fingerprint: the most
# shifted positive had two seconds in common and a weaker correlation of
# 0.9670 (FFmpeg 4.4 and 9.1). Reject shorter overlaps and ambiguous peaks.
_MIN_CORRELATION = 0.96
_MIN_OVERLAP = 2 * _HZ  # Two seconds of shared media in that fixture.


def _motion(picture: bytes) -> list[int]:
    return [b - a for a, b in zip(picture, picture[_PIXELS:])]


def _lags(a: Sample, b: Sample):
    """Find overlaps with independent evidence from motion and sound dynamics."""
    na, nb = len(a.sound), len(b.sound)
    ma, mb = _motion(a.picture), _motion(b.picture)
    for lag in range(_MIN_OVERLAP - nb, na - _MIN_OVERLAP + 1):
        i, j = max(0, lag), max(0, -lag)
        n = min(na - i, nb - j)
        if n < _MIN_OVERLAP:
            continue
        try:
            audio = correlation(a.sound[i:i + n], b.sound[j:j + n])
            if audio < _MIN_CORRELATION:
                continue
            x = ma[i * _PIXELS:(i + n - 1) * _PIXELS]
            y = mb[j * _PIXELS:(j + n - 1) * _PIXELS]
            # Static content can contain a small transient from encoder startup.
            if any(not median(sum(map(abs, z[t:t + _PIXELS])) for t in range(0, len(z), _PIXELS))
                   for z in (x, y)):
                continue
            if correlation(x, y) >= _MIN_CORRELATION:
                yield lag
        except StatisticsError:
            continue  # Silence, constant image, or no usable samples.


def compare(primary: Sample, other: Sample) -> Match:
    """Positive offset means the other clip begins later in the primary content."""
    lags = list(_lags(primary, other))
    if len(lags) != 1:
        return Match(False, 0.0, False)
    lag = lags[0]
    aligned = (
        lag == 0 and primary.keyframe and other.keyframe
        and primary.start == other.start and primary.duration == other.duration
        and primary.video_codec == other.video_codec and primary.video_config == other.video_config
        and primary.audio_codec == other.audio_codec and primary.audio_config == other.audio_config
    )
    return Match(True, lag / _HZ, aligned)
