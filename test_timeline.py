"""Offline media-window and broadcast handoff tests."""

import unittest

from playback import playlist
from timeline import Segment, Window, parse, splice

HEADER = b"#EXTM3U\n"
MASTER = HEADER + b"#EXT-X-STREAM-INF:BANDWIDTH=800000\nmain.m3u8\n"
STAMP = b"#EXT-X-PROGRAM-DATE-TIME:1970-01-01T01:00:08.500+01:00\n"
BREAK = b"#EXT-X-DISCONTINUITY\n"
FIRST = b"#EXTINF:4.5,\na.ts\n"
SECOND = b"#EXTINF:3,\nb.ts\n"


class TimelineTests(unittest.TestCase):
    def test_rewritten_window_infers_both_directions_and_keeps_offset(self):
        body, links = playlist(
            HEADER + b"#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:31\n" + FIRST + STAMP + SECOND
            + b"#EXTINF:2.5,\nc.ts\n", "https://hs.embedse.com/live.m3u8", scope="index.m3u8",
        )
        a, b, c = links
        window = parse(body)
        assert window is not None
        self.assertEqual(window, Window((
            Segment(a, 4.5, 4.0, 31, 0),
            Segment(b, 3.0, 8.5, 32, 0),
            Segment(c, 2.5, 11.5, 33, 0),
        ), 5.0, True))
        self.assertEqual(window.duration, 10.0)
        self.assertEqual(window.at(4.0), window.get(a))
        self.assertEqual(window.at(8.5), window.following(a))
        self.assertEqual(window.at(13.0), window.get(c))
        self.assertIsNone(window.at(14.0))
        self.assertIsNone(window.following(c))
        self.assertIsNone(window.get("gone.ts"))

    def test_no_extrapolation_across_discontinuities_or_ambiguous_clocks(self):
        body = HEADER + b"#EXT-X-DISCONTINUITY-SEQUENCE:3\n" + FIRST + BREAK + STAMP + SECOND
        window = parse(body + BREAK + STAMP + b"#EXTINF:3,\nc.ts\n" + BREAK + b"#EXTINF:2,\nd.ts\n#EXT-X-ENDLIST\n")
        assert window is not None
        self.assertFalse(window.live)
        self.assertEqual(window.target, 4.5)
        self.assertEqual([(s.discontinuity, s.clock) for s in window.segments],
                         [(3, None), (4, 8.5), (5, 8.5), (6, None)])
        self.assertIsNone(window.at(9.0))

    def test_absent_or_local_clock_and_implicit_sequence_are_unknown(self):
        for stamp in (b"", b"#EXT-X-PROGRAM-DATE-TIME:2026-12-12T10:00:00\n"):
            self.assertEqual(parse(HEADER + stamp + FIRST), Window((Segment("a.ts", 4.5, None, None, 0),), 4.5, True))

    def test_splice_preserves_later_discontinuities_and_is_idempotent(self):
        for prefix in (b"", b"#EXT-X-MEDIA-SEQUENCE:333\n", BREAK):
            body = splice(HEADER + prefix + STAMP + FIRST + BREAK + SECOND, 9)
            self.assertEqual(body, HEADER + b"#EXT-X-MEDIA-SEQUENCE:9\n" + BREAK + STAMP + FIRST + BREAK + SECOND)
            self.assertEqual(splice(body, 9), body)
            window = parse(body)
            assert window is not None
            self.assertEqual([s.sequence for s in window.segments], [9, 10])

    def test_masters_and_bad_timing(self):
        self.assertIsNone(parse(MASTER))
        with self.assertRaises(ValueError):
            splice(MASTER, 0)
        with self.assertRaises(ValueError):
            splice(HEADER + FIRST, -1)
        for bad in (b"", b"a.ts", b"#EXTINF:1,", b"#EXTINF:inf,\na.ts", b"#EXTINF:0,\na.ts",
                    b"#EXT-X-TARGETDURATION:nan\n" + FIRST, b"#EXT-X-MEDIA-SEQUENCE:-1\n" + FIRST,
                    b"#EXT-X-PROGRAM-DATE-TIME:oops\n" + FIRST, b"#EXTINF:1,\nhttps://example.org/a.ts"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                parse(HEADER + bad)
