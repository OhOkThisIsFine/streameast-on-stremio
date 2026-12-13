"""Exercise cross-source cuts with valid transport clock headers and independent HLS numbering."""

import unittest
from threading import Event
from unittest.mock import patch

import alignment
import continuity
import playback
import timing
from catalog import SOCKET_TIMEOUT
from test_timing import segment

ROOT = "https://hs.embedse.com/"
MAIN = ROOT + "main.m3u8"
ALT = ROOT + "backup.m3u8"
PARENT = "index.m3u8"
STEP = 4 * timing.HZ


def feed(label, edge):
    lines = ["#EXTM3U", "#EXT-X-TARGETDURATION:4", f"#EXT-X-MEDIA-SEQUENCE:{edge - 3}"]
    for i in range(edge - 3, edge + 1):
        lines += ["#EXTINF:4,", f"{label}-{i}.ts"]
    return ("\n".join(lines) + "\n").encode()


class SwitchTests(unittest.TestCase):
    def setUp(self):
        self.now = 100.0
        self.enterContext(patch.object(continuity, "monotonic", side_effect=lambda: self.now))
        self.pages = {MAIN: feed("main", 13), ALT: feed("backup", 93),
                      ROOT + "main-13.ts": segment(STEP)}
        self.engine = continuity.Engine([ALT], self.read, MAIN)
        self.engine.probing = True
        self.engine.observe(PARENT, *playback.playlist(self.pages[MAIN], MAIN, scope=PARENT))
        initial = self.engine.primary.view
        assert initial
        self.initial = initial
        self.engine.segment(initial.edge.name, initial.links[initial.edge.name])
        self.peer, = self.engine.peers
        original = self.engine._fetch_view(self.peer)
        self.peer.update(original, self.now)
        self.peer.evidence = alignment.identify(initial.edge, segment(STEP), original.edge, segment(STEP))
        self.pages[ALT] = feed("backup", 94)
        self.now += initial.window.target / 2

    def read(self, url, stop, budget):
        return self.pages[url]

    def test_verified_successor_continues_clock_and_discontinuity_counter(self):
        self.pages[ROOT + "backup-94.ts"] = segment(2 * STEP)
        body, links = self.engine.emergency(PARENT)
        self.assertNotIn(b"#EXT-X-DISCONTINUITY\n", body)
        self.assertIn(b"#EXT-X-MEDIA-SEQUENCE:14\n", body)
        name, = links
        self.assertEqual(self.engine.segment(name, links[name]), segment(2 * STEP))
        self.assertEqual(self.engine.status()["seamlessSwitches"], 1)
        self.assertEqual(self.engine.status()["emergencySwitches"], 0)
        self.assertEqual(self.engine.status()["lastHandoffGapSeconds"], 2)
        self.pages[ALT] = feed("backup", 98)
        body, _ = self.engine.replacement(PARENT)
        self.assertIn(b"#EXT-X-DISCONTINUITY-SEQUENCE:0\n", body)

    def test_cached_match_at_playhead_needs_new_media_before_a_switch(self):
        self.now = self.peer.checked
        self.pages[ALT] = feed("backup", 93)
        with self.assertRaises(OSError):
            self.engine.emergency(PARENT)
        self.assertEqual(self.engine.status()["skippedRepeatWindows"], 1)
        self.pages[ALT] = feed("backup", 94)
        self.pages[ROOT + "backup-94.ts"] = segment(2 * STEP)
        body, links = self.engine.emergency(PARENT)
        self.assertNotIn(b"#EXT-X-DISCONTINUITY\n", body)
        self.assertEqual(list(links.values()), [ROOT + "backup-94.ts"])

    def test_wrong_transport_time_forces_explicit_cut_and_retains_shift_for_late_reads(self):
        self.pages[ROOT + "backup-94.ts"] = segment(7 * STEP)
        body, links = self.engine.emergency(PARENT)
        self.assertIn(b"#EXT-X-DISCONTINUITY\n", body)
        name, = links
        self.now += 3
        self.assertEqual(self.engine.segment(name, links[name]), segment(2 * STEP))
        self.assertEqual(self.engine.segment(name, links[name]), segment(2 * STEP))
        self.assertEqual(self.engine.status()["longestDeliveryGapSeconds"], 5)
        self.assertEqual(self.engine.status()["emergencySwitches"], 1)
        self.pages[ALT] = feed("backup", 98)
        self.engine.replacement(PARENT)
        self.assertEqual(self.engine.late_segment(name), segment(2 * STEP))

    def test_recently_abandoned_source_cannot_replay_a_stalled_window(self):
        self.pages[ROOT + "backup-94.ts"] = segment(2 * STEP)
        self.engine.emergency(PARENT)
        with self.assertRaises(OSError):
            self.engine.emergency(PARENT)
        self.assertEqual(self.engine.status()["skippedRepeatWindows"], 1)
        self.now += self.initial.window.target
        self.pages[MAIN] = feed("main", 14)
        self.pages[ROOT + "main-14.ts"] = segment(3 * STEP)
        _, links = self.engine.emergency(PARENT)
        self.assertEqual(list(links.values()), [ROOT + "main-14.ts"])

    def test_ready_alternate_is_usable_while_another_playlist_is_blocked(self):
        blocked = continuity.Peer(ROOT + "blocked.m3u8")
        started, release = Event(), Event()
        original = self.engine._fetch_view

        def fetch(peer):
            if peer is blocked:
                started.set()
                release.wait(SOCKET_TIMEOUT)
                raise TimeoutError
            self.assertTrue(started.wait(SOCKET_TIMEOUT))
            return original(peer)

        with patch.object(self.engine, "_fetch_view", side_effect=fetch):
            views = self.engine._ready_views([blocked, self.peer])
            try:
                peer, _ = next(views)
                self.assertIs(peer, self.peer)
                self.assertEqual(blocked.failures, 0)
            finally:
                release.set()
                views.close()
