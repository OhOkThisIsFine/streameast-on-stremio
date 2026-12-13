"""Only media evidence can promote a candidate from probe to replacement."""

import unittest
from dataclasses import replace
from unittest.mock import patch

import alignment
import fingerprint
from timeline import Segment, Window

MAIN = Segment("one.ts", 4, 100, 23, 3)
OTHER = Segment("two.ts", 4, 200, 90, 9)
PACKET = b"\x47" + bytes(187)
SAMPLE = fingerprint.Sample("h264", "aac", 1080, 4_000_000, 50, 4, True)
LOWER = replace(SAMPLE, height=720, bitrate=1_000_000)


def window(*segments):
    return Window(segments, max(s.duration for s in segments), True)


class AlignmentTests(unittest.TestCase):
    def test_identical_bytes_anchor_unrelated_sequence_numbers_without_clocks(self):
        a, b = replace(MAIN, clock=None), replace(OTHER, clock=None)
        with patch.object(fingerprint, "inspect") as inspect:
            evidence = alignment.identify(a, PACKET, b, PACKET)
            inspect.assert_not_called()
        self.assertEqual(evidence.kind, "identical")
        self.assertTrue(evidence.verified)
        target = replace(a, sequence=24)
        replacement = replace(b, sequence=91)
        wrong = replace(b, sequence=24)
        self.assertEqual(evidence.locate(target, window(wrong, replacement)), replacement)
        self.assertIsNone(evidence.locate(replace(target, sequence=None), window(replacement)))
        self.assertIsNone(evidence.locate(replace(target, duration=6), window(replacement)))

    def test_clock_anchor_rejects_drift_missing_clocks_and_changed_epochs(self):
        evidence = alignment.identify(MAIN, PACKET, OTHER, PACKET)
        a = replace(MAIN, clock=104, sequence=24)
        b = replace(OTHER, clock=204, sequence=91)
        self.assertEqual(evidence.locate(a, window(b)), b)
        for primary, alternate in (
            (a, replace(b, clock=204.001)),
            (a, replace(b, duration=6)),
            (replace(a, clock=None), b),
            (a, replace(b, clock=None)),
            (replace(a, discontinuity=4), b),
            (a, replace(b, discontinuity=10)),
        ):
            with self.subTest(primary=primary, alternate=alternate):
                self.assertIsNone(evidence.locate(primary, window(alternate)))

    def test_probe_prefers_clock_then_distance_from_live_when_clocks_are_unknown(self):
        now = replace(OTHER, clock=100)
        later = replace(OTHER, clock=104)
        self.assertEqual(alignment.sample_point(window(MAIN), MAIN, window(now, later)), now)
        a, b = replace(MAIN, clock=None), replace(OTHER, clock=None)
        next_a, next_b = replace(a, sequence=24), replace(b, sequence=91)
        self.assertEqual(alignment.sample_point(window(a, next_a), a, window(b, next_b)), b)
        self.assertIsNone(alignment.sample_point(window(a, next_a), a, window(next_b)))
        with patch.object(fingerprint, "inspect", return_value=None):
            evidence = alignment.identify(a, b"primary", b, b"other")
        self.assertEqual(evidence.kind, "unverified")
        self.assertIsNone(evidence.locate(a, window(b), emergency=True))

    def identify(self, match, primary=MAIN):
        samples = (replace(SAMPLE, duration=primary.duration), LOWER)
        with (
            patch.object(fingerprint, "inspect", side_effect=samples),
            patch.object(fingerprint, "compare", return_value=match) as compare,
        ):
            evidence = alignment.identify(primary, b"primary", OTHER, b"other")
        compare.assert_called_once_with(*samples)
        return evidence

    def test_compatible_lower_bitrate_is_eligible(self):
        evidence = self.identify(fingerprint.Match(True, 0, True))
        self.assertEqual(evidence.kind, "synchronized")
        self.assertTrue(evidence.verified)
        self.assertEqual((evidence.bitrate, evidence.primary_rate), (LOWER.bitrate, SAMPLE.bitrate))
        self.assertEqual(evidence.codec, "h264/aac")
        self.assertEqual(evidence.locate(MAIN, window(OTHER)), OTHER)

    def test_shifted_broadcast_uses_content_offset_only_for_emergency(self):
        first = replace(MAIN, duration=6)
        evidence = self.identify(fingerprint.Match(True, 2, False), first)
        self.assertEqual(evidence.kind, "delayed")
        self.assertFalse(evidence.verified)
        target = replace(first, clock=106, sequence=24)
        replacement = replace(OTHER, clock=204, sequence=91)
        later = replace(OTHER, clock=208, sequence=92)
        self.assertIsNone(evidence.locate(target, window(replacement, later)))
        self.assertEqual(evidence.locate(target, window(replacement, later), emergency=True), replacement)

    def test_independent_or_incompatible_feeds_are_never_projected(self):
        for same_content, expected in ((False, "independent"), (True, "incompatible")):
            with self.subTest(expected=expected):
                evidence = self.identify(fingerprint.Match(same_content, 0, False))
                self.assertEqual(evidence.kind, expected)
                self.assertFalse(evidence.verified)
                self.assertIsNone(evidence.locate(MAIN, window(OTHER), emergency=True))
