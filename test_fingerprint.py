"""Calibrate the matcher against generated local MPEG-TS, never a live source."""

import subprocess
import unittest
from dataclasses import replace
from unittest.mock import patch

import fingerprint

_VIDEO = "testsrc2=size=320x180:rate=30"
_AUDIO = "aevalsrc=sin(2*PI*(300+20*t)*t)*(0.4+0.2*sin(t*t*5)):s=48000"


def _clip(*, video=_VIDEO, audio=_AUDIO, shift=0, width=320, rate="96k"):
    packet = subprocess.run(
        [fingerprint._tool("ffmpeg"), "-v", "error", "-nostdin",
         "-f", "lavfi", "-i", video, "-f", "lavfi", "-i", audio,
         "-ss", str(shift), "-t", "4", "-c:v", "libx264", "-preset", "ultrafast",
         "-vf", f"scale={width}:-2", "-c:a", "aac", "-b:a", rate, "-f", "mpegts", "pipe:1"],
        capture_output=True, check=True, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    ).stdout
    sample = fingerprint.inspect(packet)
    if sample is None:
        raise AssertionError("Generated clip was not fingerprinted")
    return sample


class FingerprintTests(unittest.TestCase):
    def test_unavailable_tools_or_invalid_data(self):
        with patch.object(fingerprint, "_tool", side_effect=FileNotFoundError):
            self.assertIsNone(fingerprint.inspect(b"\x47" + bytes(187)))
        with patch.object(fingerprint, "_run", side_effect=subprocess.CalledProcessError(1, "probe")):
            self.assertIsNone(fingerprint.inspect(b"\x47" + bytes(187)))
        with patch.object(fingerprint, "_run") as run:
            self.assertIsNone(fingerprint.inspect(b"unrelated bytes"))
            run.assert_not_called()


class GeneratedClips(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        try:
            fingerprint._tool("ffprobe")
            ffmpeg = fingerprint._tool("ffmpeg")
        except FileNotFoundError as err:
            raise unittest.SkipTest(f"Missing {err}") from err
        encoders = subprocess.run(
            [ffmpeg, "-hide_banner", "-encoders"], capture_output=True, check=True,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        if b"libx264 " not in encoders.stdout:
            raise unittest.SkipTest("Generating fixtures requires the libx264 encoder")
        cls.reference = _clip()

    def test_lower_resolution_and_bitrate_align(self):
        lower = _clip(width=160, rate="48k")
        self.assertEqual((lower.video_codec, lower.audio_codec, lower.height), ("h264", "aac", 90))
        self.assertLess(lower.bitrate, self.reference.bitrate)
        self.assertEqual(fingerprint.compare(self.reference, lower), fingerprint.Match(True, 0, True))

    def test_offset_calibration_with_half_overlap(self):
        # 4 s clips, 2 s shared, lower resolution and different AAC bitrate.
        for seconds in (1, 2):
            other = _clip(shift=seconds, width=160, rate="48k")
            self.assertEqual(fingerprint.compare(self.reference, other), fingerprint.Match(True, seconds, False))
            self.assertEqual(fingerprint.compare(other, self.reference), fingerprint.Match(True, -seconds, False))

    def test_matching_content_requires_matching_stream_configuration_for_switch(self):
        for change in (
            {"keyframe": False}, {"start": 100}, {"duration": 10},
            {"audio_config": ()}, {"video_config": ()}, {"audio_codec": "mp3"}, {"video_codec": "hevc"},
        ):
            with self.subTest(change=change):
                other = replace(self.reference, **change)
                self.assertEqual(fingerprint.compare(self.reference, other), fingerprint.Match(True, 0, False))

    def test_reject_unrelated_audio_or_picture_and_nonoverlapping_content(self):
        for other in (
            _clip(video="testsrc=size=320x180:rate=30"),
            _clip(audio="anoisesrc=r=48000:seed=42"),
            _clip(shift=8),
        ):
            self.assertEqual(fingerprint.compare(self.reference, other), fingerprint.Match(False, 0, False))

    def test_static_silent_and_short_samples_are_not_alignment_evidence(self):
        for sample in (
            _clip(video="smptebars=size=320x180:rate=30"),
            _clip(audio="anullsrc=r=48000:cl=mono"),
            replace(self.reference, sound=self.reference.sound[:1]),
        ):
            self.assertFalse(fingerprint.compare(sample, sample).same_content)
