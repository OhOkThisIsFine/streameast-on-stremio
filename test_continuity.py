"""Deterministic independent-source tests using local HLS and TS fixtures."""

import unittest
from dataclasses import replace
from unittest.mock import patch

import alignment
import continuity
import playback
from continuity import TS_HEADER, TS_PACKET, Engine, OverBudget

PACKET = b"\x47" + bytes(TS_PACKET - 1)
ROOT = "https://hs.embedse.com/"
MAIN = ROOT + "main.m3u8"
ALT = ROOT + "alt.m3u8"
PARENT = "index.m3u8"


def feed(label, sequence):
    header = f"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:{sequence}\n"
    return (header + "".join(f"#EXTINF:4,\n{label}-{n}.ts\n" for n in range(sequence, sequence + 5))).encode()


class ContinuityTests(unittest.TestCase):
    def setUp(self):
        self.now = 100.0
        self.enterContext(patch.object(continuity, "monotonic", side_effect=lambda: self.now))
        self.pages = {ALT: feed("alt", 100)}
        self.reads = []

    def read(self, url, stop, budget):
        self.reads.append((url, budget))
        data = self.pages[url]
        if isinstance(data, Exception):
            raise data
        return data

    def engine(self, *urls):
        engine = Engine(list(urls), self.read)
        engine.observe(PARENT, *playback.playlist(feed("main", 31), MAIN, scope=PARENT))
        return engine

    def test_recover_only_after_valid_media_then_continue_the_replacement(self):
        gone, broken = ROOT + "gone.m3u8", ROOT + "broken.m3u8"
        first = ROOT + "alt-102.ts"
        self.pages.update({gone: TimeoutError(), broken: feed("bad", 10),
                           ROOT + "bad-12.ts": OSError(), first: PACKET})
        # Exercise both failures before adding a usable feed. A fast healthy
        # playlist can otherwise win the race before either failure is known.
        engine = self.engine(gone, broken, ALT)
        with patch.object(engine, "peers", engine.peers[:2]), self.assertRaises(OSError):
            engine.emergency(PARENT)
        self.assertEqual(engine.status()["emergencySwitches"], 0)
        body, links = engine.emergency(PARENT)
        self.assertEqual(engine.status()["emergencySwitches"], 1)
        self.assertEqual([p.kind(self.now) for p in engine.peers[:2]], ["unreliable", "unreliable"])
        self.assertIn(b"#EXT-X-DISCONTINUITY\n", body)
        self.assertIn(b"#EXT-X-MEDIA-SEQUENCE:36\n", body)
        self.assertEqual(list(links.values()), [first, ROOT + "alt-103.ts", ROOT + "alt-104.ts"])
        self.assertEqual(engine.buffer.fetch(first), (PACKET, first))
        self.assertEqual(self.reads.count((first, None)), 1)

        self.pages[ALT] = feed("alt", 103)
        body, updated = engine.replacement(PARENT)
        self.assertNotIn(b"#EXT-X-DISCONTINUITY\n", body)
        self.assertIn(b"#EXT-X-DISCONTINUITY-SEQUENCE:1\n", body)
        self.assertIn(b"#EXT-X-MEDIA-SEQUENCE:37\n", body)
        self.assertEqual(list(updated)[:2], list(links)[1:])

    def test_rolling_date_tag_preserves_segment_identity_only_for_the_same_resource(self):
        def dated(seq, stamp):
            tag = f"#EXT-X-PROGRAM-DATE-TIME:2026-12-12T17:00:{stamp}Z\n#EXTINF:".encode()
            return feed("alt", seq).replace(b"#EXTINF:", tag, 1)

        original = self.engine()
        _, old = original.observe(PARENT, *playback.playlist(dated(100, "00.617"), MAIN, scope=PARENT))
        _, new = original.observe(PARENT, *playback.playlist(dated(101, "04.618"), MAIN, scope=PARENT), refresh=True)
        self.assertEqual(list(old)[1:], list(new)[:-1])
        engine = self.engine(ALT)
        self.pages[ALT] = dated(100, "00.617")
        self.pages[ROOT + "alt-102.ts"] = PACKET
        _, links = engine.emergency(PARENT)
        for seq, stamp in ((101, "04.618"), (102, "08.617"), (103, "12.618")):
            self.pages[ALT] = dated(seq, stamp)
            _, current = engine.replacement(PARENT)
            for name, url in links.items():
                if url in current.values():
                    self.assertEqual(current[name], url)
            links = current
        self.assertEqual(engine.switches, 1)
        self.pages[ALT] = dated(104, "16.630")
        with self.assertRaisesRegex(ValueError, "reused"):
            engine.replacement(PARENT)
        self.pages[ALT] = dated(104, "16.617").replace(b"alt-104.ts", b"different.ts")
        with self.assertRaisesRegex(ValueError, "reused"):
            engine.replacement(PARENT)

    def test_measured_offset_moves_emergency_cut_without_enabling_mid_segment_swap(self):
        engine = self.engine(ALT)
        peer = engine.peers[0]
        peer.update(engine._fetch_view(peer), self.now)
        assert engine.primary.view and peer.view
        last = engine.primary.view.edge
        peer.evidence = alignment.Evidence(last, peer.view.window.segments[1], "delayed", -last.duration)
        self.assertIsNone(engine._aligned(last, self.now))
        self.pages[ROOT + "alt-103.ts"] = PACKET
        body, links = engine.emergency(PARENT)
        self.assertIn(b"#EXT-X-DISCONTINUITY\n", body)
        self.assertEqual(next(iter(links.values())), ROOT + "alt-103.ts")

    def test_probe_requires_credit_and_counts_partial_over_budget_downloads(self):
        engine = self.engine(ALT)
        peer = engine.peers[0]
        primary = engine.primary.view
        assert primary
        sample = ROOT + "alt-104.ts"
        required = len(PACKET) * 2
        self.pages[sample] = OverBudget(required, spent=TS_HEADER)
        engine.delivered = (len(PACKET) // TS_HEADER - 1) * TS_PACKET
        engine._check(peer, primary, primary.edge, PACKET)
        self.assertEqual(self.reads, [(ALT, None)])
        engine.delivered += TS_PACKET
        engine._check(peer, primary, primary.edge, PACKET)
        self.assertEqual(self.reads[-1], (sample, len(PACKET)))
        self.assertEqual(engine.status()["sampleBytes"], TS_HEADER)
        engine.delivered = (required // TS_HEADER) * TS_PACKET
        engine._check(peer, primary, primary.edge, PACKET)
        self.assertEqual(self.reads[-1], (ALT, None))

    def test_plan_uses_measured_correspondence_and_excludes_unverified_or_stale_feeds(self):
        engine = self.engine(ALT)
        peer = engine.peers[0]
        primary = engine.primary.view
        assert primary
        self.pages[ROOT + "alt-103.ts"] = PACKET
        engine.delivered = (len(PACKET) // TS_HEADER) * TS_PACKET
        engine._check(peer, primary, primary.window.segments[-2], PACKET)
        proof = peer.evidence
        assert proof and peer.view
        self.assertEqual(proof.kind, "identical")
        self.assertEqual(engine.sampled, len(PACKET))
        item, url = primary.edge, primary.links[primary.edge.name]
        other = ROOT + "alt-104.ts"
        self.assertEqual(engine._plan(item, url, self.now)[:2], (url, other))
        for kind in ("unverified", "independent", "incompatible"):
            peer.evidence = replace(proof, kind=kind)
            self.assertEqual(engine._plan(item, url, self.now), (url, None, None))
        peer.evidence = replace(proof, kind="synchronized", primary_rate=proof.bitrate * 2)
        engine.primary.transfer = item.duration * 2
        peer.transfer = item.duration / 2
        self.assertEqual(engine._plan(item, url, self.now)[:2], (other, url))
        self.now += peer.view.window.duration
        self.assertEqual(engine._plan(item, url, self.now), (url, None, None))

    def test_rotate_checks_after_verified_feed_and_charge_interrupted_sample(self):
        third = ROOT + "third.m3u8"
        self.pages[third] = feed("third", 800)
        self.pages[ROOT + "alt-104.ts"] = PACKET
        self.pages[ROOT + "third-804.ts"] = continuity.SampleInterrupted(TS_HEADER)
        engine = self.engine(ALT, third)
        view = engine.primary.view
        assert view
        engine.delivered = len(PACKET) * (TS_PACKET // TS_HEADER) * 2
        first, second = engine.peers
        engine._check(first, view, view.edge, PACKET)
        self.assertEqual(first.kind(self.now), "identical")
        self.now += view.window.target
        self.assertIs(engine._choose_probe(self.now), second)
        engine._check(second, view, view.edge, PACKET)
        self.assertEqual(second.kind(self.now), "unreliable")
        self.assertEqual(engine.sampled, len(PACKET) + TS_HEADER)
        self.assertIs(engine._choose_probe(self.now), first)

    def test_expiring_idle_channel_releases_cached_video_and_proof(self):
        engine = self.engine(ALT)
        view = engine.primary.view
        assert view
        url = view.links[view.edge.name]
        self.pages[url] = self.pages[ROOT + "alt-104.ts"] = PACKET
        engine.probing = True
        engine.delivered = len(PACKET) * (TS_PACKET // TS_HEADER - 1)
        engine.segment(view.edge.name, url)
        peer, = engine.peers
        engine._check(peer, view, view.edge, PACKET)
        self.assertEqual(peer.kind(self.now), "identical")
        self.assertEqual(engine.buffer.fetch(url)[0], PACKET)
        self.assertEqual(self.reads.count((url, None)), 1)
        engine.expire(self.now + view.window.duration)
        self.assertIsNone(peer.evidence)
        self.assertEqual(engine.last, "")
        engine.buffer.fetch(url)
        self.assertEqual(self.reads.count((url, None)), 2)

    def test_recovery_starts_before_the_remaining_buffer_runs_out(self):
        engine = self.engine(ALT)
        peer = engine.peers[0]
        peer.update(engine._fetch_view(peer), self.now)
        assert engine.primary.view and peer.view
        item = engine.primary.view.edge
        url = engine.primary.view.links[item.name]
        peer.evidence = alignment.identify(item, PACKET, peer.view.edge, PACKET)
        engine.play_until = self.now + item.duration / 2
        # Allow half a target for a verified alternate without a transfer history.
        target = engine.primary.view.window.target
        self.assertEqual(engine._plan(item, url, self.now)[2], target / 2)
        engine.primary.transfer = item.duration
        peer.transfer = item.duration / 4
        self.assertEqual(engine._plan(item, url, self.now)[2], item.duration / 4)
        engine.play_until = self.now + engine.primary.view.window.duration
        self.assertEqual(engine._plan(item, url, self.now)[2], target / 2)
        engine.play_until = self.now + peer.transfer
        self.assertEqual(engine._plan(item, url, self.now)[2], 0)
        engine.play_until = self.now
        self.assertEqual(engine._plan(item, url, self.now)[2], 0)
