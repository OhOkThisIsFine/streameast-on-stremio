"""Continue a local HLS sequence when an emergency broadcast replaces it."""

from datetime import UTC, datetime
from math import ceil

from timeline import Segment, Window, parse, splice


def _start(window: Window) -> Segment:
    # RFC 8216 §6.3.3 recommends at least three target durations before live.
    if window.live:
        remaining = 0.0
        for segment in reversed(window.segments):
            remaining += segment.duration
            if remaining >= 3 * window.target:
                return segment
    return window.segments[0]


class Switch:
    """One handoff, reused for each refresh of the new media playlist."""

    def __init__(self, previous: Window | None, replacement: Window, start: Segment | None = None,
                 *, seamless: bool = False):
        if not replacement.segments:
            raise ValueError("Empty replacement")
        first = start or _start(replacement)
        if first.sequence is None or first not in replacement.segments:
            raise ValueError("Expected a sequenced segment in the replacement window")
        self.start = first.sequence
        self.seamless = seamless
        self.offset = 0
        self.discontinuity = 0
        self.target = ceil(replacement.target)
        if previous:
            last = previous.segments[-1]
            after = last.sequence + 1 if last.sequence is not None else len(previous.segments)
            self.offset = after - self.start
            self.discontinuity = last.discontinuity - first.discontinuity
            self.target = max(self.target, ceil(previous.target))
        self._latest = replacement

    def rewrite(self, body: bytes) -> bytes:
        window = parse(body)
        if not window or (base := window.segments[0].sequence) is None:
            raise ValueError("Missing replacement media sequence")
        prior = self._latest.segments
        old = prior[0].sequence
        if old is None or base < old or base + len(window.segments) < old + len(prior):
            raise ValueError("Replacement window moved backwards")
        for before, now in zip(prior[base - old:], window.segments, strict=False):
            if before.name != now.name or before.discontinuity != now.discontinuity:
                raise ValueError("Replacement reused a media sequence")

        skip = max(0, self.start - base)
        if skip >= len(window.segments):
            raise ValueError("Replacement has not reached the cut")
        first = window.segments[skip]
        at_cut = base + skip == self.start
        sequence = base + skip + self.offset
        # Once the marker slides out, fold it into the discontinuity counter.
        counter = first.discontinuity + self.discontinuity + int(not at_cut and not self.seamless)
        if counter < 0 or first.discontinuity < prior[0].discontinuity:
            raise ValueError("Replacement discontinuity counter reset")

        lines = body.splitlines()
        uris = [i for i, line in enumerate(lines) if line and not line.startswith(b"#")]
        head = [line for line in lines[:uris[0]] if line.startswith(
            (b"#EXTM3U", b"#EXT-X-VERSION:", b"#EXT-X-INDEPENDENT-SEGMENTS", b"#EXT-X-PLAYLIST-TYPE:")
        )]
        head.extend([f"#EXT-X-TARGETDURATION:{self.target}".encode(),
                     f"#EXT-X-MEDIA-SEQUENCE:{sequence}".encode(),
                     f"#EXT-X-DISCONTINUITY-SEQUENCE:{counter}".encode()])
        begin = uris[skip - 1] + 1 if skip else 0
        tags = [line for line in lines[begin:uris[skip]] if line.startswith((b"#EXTINF:", b"#EXT-X-PROGRAM-DATE-TIME:"))]
        if first.clock is not None and not any(line.startswith(b"#EXT-X-PROGRAM-DATE-TIME:") for line in tags):
            stamp = datetime.fromtimestamp(first.clock, UTC).isoformat()
            tags.insert(0, f"#EXT-X-PROGRAM-DATE-TIME:{stamp}".encode())
        result = b"\n".join(head + tags + lines[uris[skip]:]) + b"\n"
        if at_cut and not self.seamless:
            result = splice(result, sequence)
        self._latest = window
        return result
