"""Exercise the real buffer and timeline without network or video decoders."""

import unittest
from collections import Counter
from threading import Event
from unittest.mock import patch

import alignment
import continuity
from catalog import SOCKET_TIMEOUT

PACKET = b"\x47" + bytes(187)
RECOVERY = b"\x47" + bytes([1]) * 187
PEER = "https://hs.embedse.com/standby/index.m3u8"
STANDBY = (b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:901\n"
           b"#EXTINF:4,\nfirst.ts\n#EXTINF:4,\nsecond.ts\n")
MAIN = STANDBY.replace(b"901", b"20")
LINKS = {"first.ts": "primary-1", "second.ts": "primary-2"}


class ResilienceTests(unittest.TestCase):
    def test_stalled_lookahead_is_shared_then_cancelled_after_a_verified_rescue(self):
        now = 0.0
        started, cancelled = Event(), Event()
        calls = Counter()

        def read(url, stop, credit):
            nonlocal now
            calls[url] += 1
            if url == "primary-1":
                now += 1
                return PACKET
            if url == "primary-2":
                started.set()
                if stop.wait(SOCKET_TIMEOUT):
                    cancelled.set()
                raise TimeoutError
            if url == PEER:
                return STANDBY
            if url == PEER.replace("index.m3u8", "first.ts"):
                self.assertEqual(credit, len(PACKET))
                now += 2  # A 2 s probe leaves 2 s of a 4 s playback runway.
                return PACKET
            self.assertEqual(url, PEER.replace("index.m3u8", "second.ts"))
            return RECOVERY

        with patch.object(continuity, "monotonic", side_effect=lambda: now):
            engine = continuity.Engine([PEER], read)
            engine.observe("index.m3u8", MAIN, LINKS)
            # Seed exactly enough prior deliveries to earn a single sample.
            engine.delivered = len(PACKET) * (continuity.TS_PACKET // continuity.TS_HEADER - 1)
            engine.probing = True  # Drive this probe synchronously.
            first = engine.segment("first.ts", LINKS["first.ts"])
            self.assertTrue(started.wait(SOCKET_TIMEOUT))
            view = engine.primary.view
            assert view
            peer, = engine.peers
            engine._check(peer, view, view.window.segments[0], first)
            self.assertEqual(peer.kind(now), "identical")
            self.assertEqual(engine.play_until - now, peer.transfer)
            self.assertEqual(engine.segment("second.ts", LINKS["second.ts"]), RECOVERY)
            self.assertTrue(cancelled.wait(SOCKET_TIMEOUT))
            self.assertEqual(engine.segment("second.ts", LINKS["second.ts"]), RECOVERY)
            self.assertEqual(calls["primary-2"], 1)
            self.assertEqual(sum(calls.values()), 5)
            status = engine.status()
            self.assertEqual(status["alignedRecoveries"], 1)
            self.assertEqual(status["sampleBytes"], len(PACKET))

    def test_independent_source_never_substitutes_a_segment(self):
        requested = []

        def read(url, stop, credit):
            if url == PEER:
                return STANDBY
            requested.append(url)
            if url == LINKS["second.ts"]:
                raise TimeoutError
            return RECOVERY

        engine = continuity.Engine([PEER], read)
        engine.observe("index.m3u8", MAIN, LINKS)
        main = engine.primary.view
        assert main
        peer, = engine.peers
        other = engine._fetch_view(peer)
        peer.update(other, continuity.monotonic())
        peer.evidence = alignment.Evidence(main.edge, other.edge, "independent")
        with self.assertRaises(TimeoutError):
            engine.segment("second.ts", LINKS["second.ts"])
        self.assertEqual(requested, [LINKS["second.ts"]])
        self.assertEqual(engine.status()["alignedRecoveries"], 0)
