"""Offline tests for a persistent change of live HLS source."""

import unittest

from handoff import Switch
from timeline import Window, parse

BREAK = b"#EXT-X-DISCONTINUITY\n"


def feed(seq: int, count: int, target: int = 4, discontinuity: int = 0, start: int | None = None) -> bytes:
    lines = ["#EXTM3U", "#EXT-X-VERSION:3", f"#EXT-X-TARGETDURATION:{target}",
             f"#EXT-X-MEDIA-SEQUENCE:{seq}", f"#EXT-X-DISCONTINUITY-SEQUENCE:{discontinuity}"]
    for number in range(seq, seq + count):
        if number == start:
            lines.append("#EXT-X-DISCONTINUITY")
        lines.extend(["#EXTINF:4,", f"segment-{number}.ts"])
    return ("\n".join(lines) + "\n").encode()


def window(body: bytes) -> Window:
    result = parse(body)
    assert result is not None
    return result


class HandoffTests(unittest.TestCase):
    def test_cut_slides_through_updates_without_repeating_or_losing_counter(self):
        previous = window(feed(98, 3, target=6, discontinuity=7))
        replacement = feed(20, 6, discontinuity=2)
        switch = Switch(previous, window(replacement))
        first = switch.rewrite(replacement)
        self.assertEqual(switch.rewrite(replacement), first)
        self.assertEqual(first.count(BREAK), 1)
        self.assertIn(b"#EXT-X-DISCONTINUITY-SEQUENCE:7\n", first)
        self.assertEqual(window(first).target, 6)
        self.assertEqual([(s.name, s.sequence, s.discontinuity) for s in window(first).segments], [
            ("segment-23.ts", 101, 8), ("segment-24.ts", 102, 8), ("segment-25.ts", 103, 8)])
        middle = switch.rewrite(feed(21, 6, discontinuity=2))
        self.assertEqual(middle.count(BREAK), 1)
        self.assertEqual(window(middle).segments[:3], window(first).segments)

        later = switch.rewrite(feed(24, 6, discontinuity=2, start=27))
        self.assertIn(b"#EXT-X-DISCONTINUITY-SEQUENCE:8\n", later)
        self.assertEqual(later.count(BREAK), 1)
        self.assertEqual(window(later).segments[0], window(first).segments[1])
        self.assertEqual(window(later).segments[3].discontinuity, 9)
        newest = switch.rewrite(feed(28, 6, discontinuity=3))
        self.assertNotIn(BREAK, newest)
        self.assertIn(b"#EXT-X-DISCONTINUITY-SEQUENCE:9\n", newest)
        self.assertEqual(window(newest).segments[0].sequence, 106)

    def test_custom_start_trims_and_retains_clock_anchor(self):
        body = feed(170, 4).replace(b"#EXTINF:", b"#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n#EXTINF:", 1)
        replacement = window(body)
        last = window(feed(0, 2).replace(b"#EXT-X-MEDIA-SEQUENCE:0\n", b""))
        switch = Switch(last, replacement, start=replacement.segments[1])
        handoff = switch.rewrite(body)
        self.assertNotIn(b"segment-170.ts", handoff)
        self.assertLess(handoff.index(BREAK), handoff.index(b"#EXT-X-PROGRAM-DATE-TIME:"))
        self.assertEqual(window(handoff).segments[0].clock, 4.0)
        self.assertEqual(window(handoff).segments[0].sequence, 2)

    def test_short_feed_collapses_preexisting_initial_break(self):
        body = feed(0, 2, start=0)
        switch = Switch(None, window(body))
        result = switch.rewrite(body)
        self.assertEqual(result.count(BREAK), 1)
        self.assertEqual(len(window(result).segments), 2)

    def test_unknown_or_reset_sequence_cannot_replace_the_timeline(self):
        body = feed(30, 4)
        missing = body.replace(b"#EXT-X-MEDIA-SEQUENCE:30\n", b"")
        with self.assertRaises(ValueError):
            Switch(None, window(missing))
        with self.assertRaises(ValueError):
            Switch(None, window(body), window(feed(50, 1)).segments[0])
        switch = Switch(None, window(body))
        first = switch.rewrite(body)
        for stale in (missing, feed(0, 4), feed(30, 3), body.replace(b"segment-32.ts", b"alien.ts"),
                      b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000\nmain.m3u8\n"):
            with self.subTest(stale=stale), self.assertRaises(ValueError):
                switch.rewrite(stale)
        self.assertEqual(switch.rewrite(body), first)
