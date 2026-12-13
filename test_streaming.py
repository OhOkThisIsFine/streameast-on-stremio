"""Exercise sliding and stalled HLS playlists through the local player interface."""

import unittest
from unittest.mock import Mock, patch

import addon
import continuity

ROOT = "https://hs.embedse.com/"
MAIN = ROOT + "main.m3u8"
ALTERNATE = ROOT + "other.m3u8"
DURATION = 4


def packet(sequence):
    return b"\x47" + sequence.to_bytes(2) + bytes(185)


class LivePlaylistTests(unittest.TestCase):
    def setUp(self):
        self.now = 100.0
        self.pages = {}
        for module in (addon, continuity):
            self.enterContext(patch.object(module, "monotonic", side_effect=lambda: self.now))
        self.enterContext(patch.object(addon, "read_media", self.read))
        self.engine = continuity.Engine([], self.read, MAIN)
        self.channel = addon.Channel(MAIN, engine=self.engine)

    def read(self, url, *args):
        return self.pages[url]

    def publish(self, sequence, count, url=MAIN):
        lines = ["#EXTM3U", f"#EXT-X-TARGETDURATION:{DURATION}", f"#EXT-X-MEDIA-SEQUENCE:{sequence}"]
        for number in range(sequence, sequence + count):
            lines.extend([f"#EXTINF:{DURATION},", f"{number}.ts"])
            self.pages[ROOT + f"{number}.ts"] = packet(number)
        self.pages[url] = ("\n".join(lines) + "\n").encode()

    def reload(self):
        return self.channel.get(addon.INDEX)[1].decode()

    def test_late_playlist_cannot_roll_back_newest_advertised_segment(self):
        self.publish(201, 4)
        announced = self.reload()
        latest = announced.splitlines()[-1]
        self.publish(200, 4)
        self.assertEqual(self.reload(), announced)
        self.assertEqual(self.channel.get(latest), ("video/mp2t", packet(204)))

    def test_retired_segment_survives_its_longest_playlist_plus_one_segment(self):
        # RFC 8216 §6.2.2 measures availability from removal, even if the
        # playlist shortened before the segment dropped out.
        self.publish(200, 6)
        name = [line for line in self.reload().splitlines() if line.endswith(".ts")][2]
        self.now += DURATION
        self.publish(202, 5)
        self.assertIn(name, self.reload())
        self.now += DURATION
        self.publish(203, 5)
        self.assertNotIn(name, self.reload())
        deadline = self.now + 6 * DURATION + DURATION
        self.now = deadline - 1
        self.engine.expire(self.now)
        self.assertEqual(self.channel.get(name), ("video/mp2t", packet(202)))
        self.now = deadline + 1
        self.engine.expire(self.now)
        with self.assertRaises(KeyError):
            self.channel.get(name)

    def test_stale_playlist_recovers_on_detecting_refresh(self):
        self.channel.engine = continuity.Engine([ALTERNATE], self.read, MAIN)
        self.publish(201, 4)
        self.publish(901, 3, ALTERNATE)
        self.assertIn("#EXT-X-MEDIA-SEQUENCE:201\n", self.reload())
        self.now += 4 * DURATION
        replacement = self.reload()
        self.assertIn("#EXT-X-DISCONTINUITY\n", replacement)
        self.assertIn("#EXT-X-MEDIA-SEQUENCE:205\n", replacement)
        self.assertEqual(self.channel.get(replacement.splitlines()[-1]), ("video/mp2t", packet(903)))

    def test_extra_startup_room_is_released_on_next_refresh(self):
        # The observed UFC feed published seven ~4 s segments with target 5.
        self.publish(200, 7)
        self.pages[MAIN] = self.pages[MAIN].replace(b"TARGETDURATION:4", b"TARGETDURATION:5")
        initial = self.reload()
        self.assertEqual(initial.count("#EXTINF:"), 6)
        self.assertEqual(self.reload(), initial)
        self.assertEqual(self.channel.get(initial.splitlines()[-1])[1], packet(205))
        full = self.reload()
        self.assertEqual(full.count("#EXTINF:"), 7)
        self.assertEqual(self.channel.get(full.splitlines()[-1])[1], packet(206))

    def test_broken_successor_is_replaced_before_the_client_requests_it(self):
        self.publish(200, 4)
        self.publish(900, 4, ALTERNATE)

        def read(url, *args):
            if url == ROOT + "204.ts":
                raise TimeoutError
            return self.read(url)

        engine = continuity.Engine([ALTERNATE], read, MAIN)
        self.channel.engine = engine
        self.channel.backups = (Mock(),)
        last = self.reload().splitlines()[-1]
        self.assertEqual(self.channel.get(last)[1], packet(203))
        self.publish(201, 4)
        with patch.object(addon.provider, "resolve") as resolve:
            next_view = self.reload()
            resolve.assert_not_called()
        self.assertIn("#EXT-X-DISCONTINUITY\n", next_view)
        self.assertIn("#EXT-X-MEDIA-SEQUENCE:204\n", next_view)
        first = next(line for line in next_view.splitlines() if line.endswith(".ts"))
        # One target duration is already queued, so the cut needs two more.
        self.assertEqual(self.channel.get(first)[1], packet(902))
        self.assertEqual(engine.status()["liveEdgeErrors"], 1)
        self.assertEqual(engine.status()["emergencySwitches"], 1)

    def test_startup_cushion_does_not_shift_the_fingerprint_comparison(self):
        self.publish(200, 7)
        self.publish(900, 7, ALTERNATE)
        self.pages[MAIN] = self.pages[MAIN].replace(b"TARGETDURATION:4", b"TARGETDURATION:5")
        self.pages[ROOT + "905.ts"] = packet(205)
        engine = continuity.Engine([ALTERNATE], self.read, MAIN)
        self.channel.engine = engine
        self.reload()
        view = engine.primary.view
        assert view
        self.assertEqual(view.edge.sequence, 205)
        self.assertEqual(view.held_back, DURATION)
        engine.delivered = len(packet(205)) * (continuity.TS_PACKET // continuity.TS_HEADER)
        peer, = engine.peers
        engine._check(peer, view, view.edge, packet(205))
        self.assertEqual(peer.kind(self.now), "identical")
        self.assertEqual(engine.sampled, len(packet(205)))

    def test_successor_is_downloaded_only_once(self):
        self.publish(200, 4)
        self.publish(900, 4, ALTERNATE)
        read = Mock(side_effect=self.read)
        self.channel.engine = continuity.Engine([ALTERNATE], read, MAIN)
        self.channel.get(self.reload().splitlines()[-1])
        self.publish(201, 4)
        name = self.reload().splitlines()[-1]
        self.assertEqual(self.channel.get(name)[1], packet(204))
        self.assertEqual(self.channel.get(name)[1], packet(204))
        self.assertEqual(sum(call.args[0] == ROOT + "204.ts" for call in read.call_args_list), 1)
