"""Timing for validated, locally rewritten HLS media playlists."""

from dataclasses import dataclass, replace
from datetime import datetime
from math import fsum, isfinite


@dataclass(frozen=True)
class Segment:
    name: str
    duration: float
    clock: float | None
    sequence: int | None
    discontinuity: int


@dataclass(frozen=True)
class Window:
    segments: tuple[Segment, ...]
    target: float
    live: bool

    @property
    def duration(self) -> float:
        return fsum(s.duration for s in self.segments)

    def get(self, name: str) -> Segment | None:
        return next((s for s in self.segments if s.name == name), None)

    def following(self, name: str) -> Segment | None:
        segments = iter(self.segments)
        for segment in segments:
            if segment.name == name:
                return next(segments, None)
        return None

    def at(self, clock: float) -> Segment | None:
        """Accept only an unambiguous match, even if the encoder clock reset."""
        matches = [s for s in self.segments if s.clock is not None and s.clock <= clock < s.clock + s.duration]
        return matches[0] if len(matches) == 1 else None


def _seconds(value: str) -> float:
    seconds = float(value)
    if not isfinite(seconds) or seconds <= 0:
        raise ValueError("Invalid playlist duration")
    return seconds


def parse(body: bytes) -> Window | None:
    """Read a local playlist. Master playlists have no media timeline."""
    segments: list[Segment] = []
    target = duration = clock = sequence = None
    discontinuity = 0
    live = True
    for line in body.decode().splitlines():
        tag, _, arg = line.partition(":")
        if tag == "#EXT-X-STREAM-INF":
            return None
        if tag == "#EXT-X-TARGETDURATION":
            target = _seconds(arg)
        elif tag in ("#EXT-X-MEDIA-SEQUENCE", "#EXT-X-DISCONTINUITY-SEQUENCE"):
            if segments or not arg.isdecimal():
                raise ValueError("Invalid playlist sequence")
            if tag == "#EXT-X-MEDIA-SEQUENCE":
                sequence = int(arg)
            else:
                discontinuity = int(arg)
        elif tag == "#EXT-X-DISCONTINUITY":
            discontinuity += 1
            clock = None
        elif tag == "#EXT-X-PROGRAM-DATE-TIME":
            stamp = datetime.fromisoformat(arg)
            # Never assume a timezone from the viewer's PC.
            clock = stamp.timestamp() if stamp.tzinfo else None
        elif tag == "#EXT-X-ENDLIST":
            live = False
        elif tag == "#EXTINF":
            if duration is not None:
                raise ValueError("Missing segment URI")
            duration = _seconds(arg.partition(",")[0])
        elif line and not line.startswith("#"):
            if duration is None or not line.endswith(".ts") or "/" in line:
                raise ValueError("Expected a local media segment")
            segments.append(Segment(line, duration, clock, sequence, discontinuity))
            if clock is not None:
                clock += duration
            if sequence is not None:
                sequence += 1
            duration = None
    if not segments or duration is not None:
        raise ValueError("Incomplete media playlist")

    # A clock anchor can first appear partway through a continuity period.
    for i in reversed(range(len(segments) - 1)):
        prev, current = segments[i], segments[i + 1]
        if prev.clock is None and current.clock is not None and prev.discontinuity == current.discontinuity:
            segments[i] = replace(prev, clock=current.clock - prev.duration)
    return Window(tuple(segments), target or max(s.duration for s in segments), live)


def splice(body: bytes, seq: int) -> bytes:
    """Mark the first segment after a broadcast change and rebase its sequence."""
    if seq < 0 or parse(body) is None:
        raise ValueError("Expected a media playlist and nonnegative sequence")
    lines = body.splitlines()
    first = next(i for i, line in enumerate(lines) if not line.startswith(b"#") and line)
    head = [line for line in lines[:first]
            if not line.startswith(b"#EXT-X-MEDIA-SEQUENCE:") and line != b"#EXT-X-DISCONTINUITY"]
    pos = next(i for i, line in enumerate(head) if line.startswith((b"#EXTINF:", b"#EXT-X-PROGRAM-DATE-TIME:")))
    head[pos:pos] = [f"#EXT-X-MEDIA-SEQUENCE:{seq}".encode(), b"#EXT-X-DISCONTINUITY"]
    return b"\n".join(head + lines[first:]) + b"\n"
