"""Establish a correspondence from media evidence, never from server labels."""

from dataclasses import dataclass
from hashlib import sha256
from math import fsum

import fingerprint
from timeline import Segment, Window


@dataclass(frozen=True)
class Evidence:
    primary: Segment
    alternate: Segment
    kind: str
    offset: float = 0.0
    bitrate: int = 0
    primary_rate: int = 0
    codec: str = ""

    @property
    def verified(self) -> bool:
        return self.kind in ("identical", "synchronized")

    def locate(self, segment: Segment, window: Window, *, emergency: bool = False) -> Segment | None:
        """Project the measured offset onto a later segment in this continuity period."""
        a, b = self.primary, self.alternate
        if not self.verified and not (emergency and self.kind == "delayed"):
            return None
        if segment.discontinuity != a.discontinuity:
            return None
        if a.clock is not None and b.clock is not None and segment.clock is None and not emergency:
            return None
        match = None
        if a.clock is not None and b.clock is not None and segment.clock is not None:
            when = b.clock + (segment.clock - a.clock) - self.offset
            match = window.at(when + segment.duration / 2)
            # The observed program dates are precise to milliseconds.
            if not emergency and (not match or match.clock is None or round(match.clock - when, 3)):
                return None
        elif a.sequence is not None and b.sequence is not None and segment.sequence is not None:
            if a.duration != b.duration or segment.duration != a.duration:
                return None
            shift = round(self.offset / a.duration) if emergency else 0
            number = b.sequence + segment.sequence - a.sequence - shift
            match = next((s for s in window.segments if s.sequence == number), None)
        if not match or match.discontinuity != b.discontinuity:
            return None
        if not emergency and match.duration != segment.duration:
            return None
        return match


def sample_point(main: Window, segment: Segment, other: Window, *, held_back: float = 0.0) -> Segment | None:
    """Select a probe only. Equal distances from live are not proof of synchronization."""
    if segment.clock is not None:
        candidate = other.at(segment.clock + segment.duration / 2)
        if candidate:
            return candidate
    # The initial local playlist can omit the newest media to build a cushion.
    # Compare both feeds against their upstream edges, including that hidden tail.
    remaining = held_back + fsum(x.duration for x in main.segments[main.segments.index(segment):]) - segment.duration / 2
    for item in reversed(other.segments):
        if remaining < item.duration:
            return item
        remaining -= item.duration
    return None


def identify(a: Segment, first: bytes, b: Segment, second: bytes) -> Evidence:
    if sha256(first).digest() == sha256(second).digest() and a.duration == b.duration:
        return Evidence(a, b, "identical", bitrate=round(len(second) * 8 / b.duration))
    primary = fingerprint.inspect(first)
    alternate = fingerprint.inspect(second)
    if not primary or not alternate:
        return Evidence(a, b, "unverified")
    match = fingerprint.compare(primary, alternate)
    if match.same_content and match.compatible and a.duration == b.duration and not match.offset:
        kind = "synchronized"
    elif match.same_content:
        kind = "delayed" if match.offset or primary.start != alternate.start else "incompatible"
    else:
        kind = "independent"
    return Evidence(a, b, kind, match.offset, alternate.bitrate, primary.bitrate,
                    f"{alternate.video_codec}/{alternate.audio_codec}")
