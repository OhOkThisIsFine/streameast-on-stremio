"""Offline transport packet fixtures with explicit MPEG clock bit layouts."""

import unittest

import timing

WRAP = 2**33


def stamp(prefix: str, ticks: int) -> bytes:
    bits = f"{ticks % WRAP:033b}"
    field = f"{prefix}{bits[:3]}1{bits[3:18]}1{bits[18:]}1"
    return int(field, 2).to_bytes(5, "big")


def clock(ticks: int, extension: int) -> bytes:
    field = f"{ticks % WRAP:033b}111111{extension:09b}"
    return int(field, 2).to_bytes(6, "big")


def segment(pts: int) -> bytes:
    # Distinct audio, decode and program times catch accidental A/V realignment.
    audio = bytes.fromhex("47 41 01 11 00 00 01 c0 00 b2 80 80 05") + stamp("0010", pts - 1920)
    clocks = clock(pts - 9000, 299) + clock(pts - 12000, 1)
    video = (bytes.fromhex("47 41 00 32 0d 18") + clocks + bytes.fromhex("00 00 01 e0 00 00 80 c0 0a")
             + stamp("0011", pts) + stamp("0001", pts - 3003))
    return audio.ljust(188, b"a") + video.ljust(188, b"v")


class ClockTests(unittest.TestCase):
    def test_shift_all_clocks_without_changing_payload_or_extensions(self):
        start = 0x123456789
        original = segment(start)
        self.assertEqual(timing.first_video(original), start)
        self.assertEqual(timing.translate(original, 0), original)
        for shift in (90000, -90000, WRAP + 1, -WRAP - 1):
            with self.subTest(shift=shift):
                shifted = timing.translate(original, shift)
                self.assertEqual(shifted, segment(start + shift))
                self.assertEqual(timing.first_video(shifted), (start + shift) % WRAP)
                self.assertEqual(timing.translate(shifted, -shift), original)

    def test_wraps_both_directions_across_multiple_packets(self):
        data = segment(WRAP - 1) + segment(3002)
        self.assertEqual(timing.translate(data, 1), segment(0) + segment(3003))
        self.assertEqual(timing.translate(segment(0), -1), segment(WRAP - 1))

    def test_no_video_and_continuation_payload_with_pes_like_bytes(self):
        audio = segment(12345)[:188]
        self.assertIsNone(timing.first_video(audio))
        continuation = bytes.fromhex("47 01 00 13") + audio[4:]
        self.assertEqual(timing.translate(continuation, 90), continuation)
        self.assertIsNone(timing.first_video(continuation))

    def test_malformed_later_packet_aborts_entire_translation(self):
        before = segment(123456)
        video = before[188:]
        bad_marker = video[:27] + bytes([video[27] & 0xFE]) + video[28:]
        for malformed in (
            video[:-1],
            b"X" + video[1:],
            video[:3] + b"\xb2" + video[4:],
            video[:4] + b"\xff" + video[5:],
            video[:4] + b"\x06" + video[5:],
            video[:26] + b"\x05" + video[27:],
            bad_marker,
        ):
            with self.subTest(header=malformed[:32]):
                self.assertIsNone(timing.first_video(malformed))
                self.assertEqual(timing.translate(before + malformed, 90), before + malformed)
