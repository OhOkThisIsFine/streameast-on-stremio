"""Exercise the Stremio HTTP contract without visiting any real mirrors."""

import json
import unittest
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier, Thread
from unittest.mock import patch
from urllib.parse import quote, urljoin
from urllib.request import urlopen

import addon
import continuity
import provider
from schedule import Event

BACKUP = provider.Option("https://v2.streameast.fi", "/nba/finals-1/1", "Main")
PRIMARY = "https://hs.embedse.com/first.m3u8"
SECONDARY = "https://hs.embedse.com/second.m3u8"
PACKET = b"\x47" + bytes(187)


class MediaReadTests(unittest.TestCase):
    def test_sample_budget_rejects_known_length_and_limits_unknown_length(self):
        with patch.object(addon, "build_opener") as opener:
            response = opener.return_value.open.return_value.__enter__.return_value
            response.length = len(PACKET) * 2
            with self.assertRaises(continuity.OverBudget) as error:
                addon.read_media(PRIMARY, budget=len(PACKET))
            response.read1.assert_not_called()
            self.assertEqual(error.exception.spent, 0)
            response.length = None
            response.read1.return_value = PACKET
            with self.assertRaises(continuity.OverBudget) as error:
                addon.read_media(PRIMARY, budget=len(PACKET))
            response.read1.assert_called_once_with(len(PACKET))
            self.assertEqual(error.exception.spent, len(PACKET))

    def test_sample_truncation_is_charged_and_never_delivered(self):
        with patch.object(addon, "build_opener") as opener:
            response = opener.return_value.open.return_value.__enter__.return_value
            response.length = len(PACKET) * 2
            for failure in (b"", TimeoutError()):
                response.read1.side_effect = [PACKET, failure]
                with self.assertRaises(continuity.SampleInterrupted) as error:
                    addon.read_media(PRIMARY, budget=response.length)
                self.assertEqual(error.exception.spent, len(PACKET))


class AddonTests(unittest.TestCase):
    def setUp(self):
        self.game = Event("/nba/finals-1/", "Blue Jays vs Bears", "NBA", True)
        other = Event("/nhl/round-2/", "Lynx vs Wolves", "NHL", False)
        self.enterContext(patch.object(provider, "discover", return_value=(["https://mirror.test"], [self.game, other])))
        self.broadcasts = self.enterContext(patch.object(provider, "broadcasts", return_value=[]))
        self.media = self.enterContext(patch.object(addon, "read_media"))
        server = self.enterContext(addon.make_server(0))
        self.base = f"http://127.0.0.1:{server.server_port}/"
        Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.shutdown)

    def get_json(self, path):
        with urlopen(self.base + path) as response:
            self.assertEqual(response.headers.get_content_type(), "application/json")
            self.assertEqual(response.headers["Access-Control-Allow-Origin"], "*")
            return json.load(response)

    def test_catalog_to_native_hls(self):
        source = "https://hs.embedse.com/game.m3u8?private=playlist"
        segment = "https://media.tiktokcdn.com/one.image?private=segment"
        self.broadcasts.return_value = [provider.Broadcast("Main", source)]
        packet = b"\x47" + bytes(187)
        pages = {
            source: f"#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6,\n{segment}\n".encode(),
            segment: packet,
        }
        self.media.side_effect = lambda url, *args: pages[url]
        manifest = self.get_json("manifest.json")
        self.assertEqual(set(manifest["resources"]), {"catalog", "meta", "stream"})
        catalog = manifest["catalogs"][0]
        path = f"catalog/{catalog['type']}/{catalog['id']}"
        games = self.get_json(path + ".json")["metas"]
        self.assertEqual(len(games), 2)
        game, = self.get_json(path + "/search=blue%20jays.json")["metas"]
        self.assertIn(self.game.name, game["name"])
        key = quote(game["id"], safe="")
        meta = self.get_json(f"meta/tv/{key}.json")["meta"]
        self.assertEqual(meta["id"], game["id"])
        stream, = self.get_json(f"stream/tv/{key}.json")["streams"]
        self.assertNotIn("externalUrl", stream)
        self.assertNotIn("private=", json.dumps(stream))
        self.assertTrue(stream["url"].startswith(self.base))
        refreshed = self.get_json(f"stream/tv/{key}.json")["streams"]
        self.assertEqual(refreshed, [stream])
        upcoming, = self.get_json("stream/tv/streameast:nhl:round-2.json")["streams"]
        self.assertEqual(upcoming["name"], "StreamEast")
        self.assertEqual(upcoming["description"], "Lynx vs Wolves")
        self.assertNotEqual(upcoming["url"], stream["url"])
        with urlopen(stream["url"]) as playlist:
            self.assertEqual(playlist.headers.get_content_type(), "application/vnd.apple.mpegurl")
            text = playlist.read().decode()
        self.assertTrue(text.startswith("#EXTM3U"))
        self.assertNotIn("private=", text)
        uri, = [line for line in text.splitlines() if not line.startswith("#")]
        local = urljoin(stream["url"], uri)
        self.assertTrue(local.startswith(self.base))
        with urlopen(local) as video:
            self.assertEqual(video.headers.get_content_type(), "video/mp2t")
            self.assertEqual(video.read(), packet)

    def test_unknown_event_never_requests_playback(self):
        self.assertIsNone(self.get_json("meta/tv/streameast:nba:gone.json")["meta"])
        self.assertEqual(self.get_json("stream/tv/streameast:nba:gone.json")["streams"], [])
        self.broadcasts.assert_not_called()
        self.media.assert_not_called()

    def test_auto_compares_five_playlists_and_only_downloads_from_winner(self):
        root = "https://hs.embedse.com/"
        sources = [provider.Broadcast(f"Server {i}", root + str(i) + ".m3u8") for i in range(1, 6)]
        self.broadcasts.return_value = sources
        # Live UFC playlist lengths, target durations and typical segment durations.
        sizes = [(4, 7, 6.006), (7, 5, 4.004), (18, 5, 4.004), (4, 4, 4.004), (12, 3, 2.002)]
        pages = {}
        for i, (source, (length, target, duration)) in enumerate(zip(sources, sizes), 1):
            header = f"#EXTM3U\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-MEDIA-SEQUENCE:10\n"
            pages[source.url] = (header + "".join(
                f"#EXTINF:{duration},\n{i}/{n}.ts\n" for n in range(length))).encode()
        self.media.side_effect = lambda url, *args: pages.get(url, PACKET)
        path = f"stream/tv/{addon.event_id(self.game)}.json"
        stream, = self.get_json(path)["streams"]
        self.assertEqual(stream["name"], "Watch Live")
        self.assertEqual(stream["description"], self.game.name)
        self.media.assert_not_called()
        with urlopen(stream["url"]) as response:
            segments = [line for line in response.read().decode().splitlines() if line.endswith(".ts")]
            first = segments[-3]
        self.assertTrue(first.endswith(".ts"))
        with urlopen(urljoin(stream["url"], first)) as response:
            self.assertEqual(response.read(), PACKET)
        requests = [call.args[0] for call in self.media.call_args_list]
        self.assertTrue(all(s.url in requests for s in sources))
        self.assertEqual(requests.count(root + "3/14.ts"), 1)
        self.assertTrue(all(url.startswith(root + "3/") for url in requests if url.endswith(".ts")))
        self.assertEqual(self.get_json(path)["streams"], [stream])
        self.broadcasts.assert_called_once()
        with urlopen(self.base + "diagnostics.json") as response:
            status, = json.load(response)["playback"]
        self.assertEqual((status["sourceCount"], status["activeSource"]), (5, 3))
        self.assertNotIn("https:", str(status))

    def test_auto_skips_dead_playlist_and_unusable_media_under_one_url(self):
        dead = "https://hs.embedse.com/dead.m3u8"
        self.broadcasts.return_value = [provider.Broadcast(n, url) for n, url in
                                        [("Dead", dead), ("Broken", PRIMARY), ("Working", SECONDARY)]]
        pages = {
            PRIMARY: b"#EXTM3U\n#EXTINF:4,\nbroken.ts\n#EXTINF:4,\nbroken2.ts",
            SECONDARY: b"#EXTM3U\n#EXTINF:4,\nworking.ts",
            "https://hs.embedse.com/broken.ts": b"invalid",
            "https://hs.embedse.com/working.ts": PACKET,
        }

        def read(url, *args):
            if url == dead:
                raise TimeoutError
            return pages[url]

        self.media.side_effect = read
        stream, = self.get_json(f"stream/tv/{addon.event_id(self.game)}.json")["streams"]
        with urlopen(stream["url"]) as response:
            segment = response.read().decode().splitlines()[-1]
        with urlopen(urljoin(stream["url"], segment)) as response:
            self.assertEqual(response.read(), PACKET)
        with urlopen(self.base + "diagnostics.json") as response:
            status, = json.load(response)["playback"]
        self.assertEqual((status["activeSource"], status["startupRejections"]), (3, 2))

    def test_http_recovers_from_unknown_host_and_reports_no_private_urls(self):
        self.broadcasts.return_value = [provider.Broadcast("Main", PRIMARY, (BACKUP,))]
        pages = {
            PRIMARY: b"#EXTM3U\n#EXTINF:6,\nhttps://new-cdn.example/private?key=secret\n",
            SECONDARY: b"#EXTM3U\n#EXTINF:6,\nhttps://media.tiktokcdn.com/play\n",
            "https://media.tiktokcdn.com/play": PACKET,
        }
        self.media.side_effect = lambda url, *args: pages[url]
        stream, = self.get_json(f"stream/tv/{addon.event_id(self.game)}.json")["streams"]
        with patch.object(provider, "resolve", return_value=SECONDARY) as resolve:
            with urlopen(stream["url"]) as response:
                segment = response.read().decode().splitlines()[-1]
            with urlopen(urljoin(stream["url"], segment)) as response:
                self.assertEqual(response.read(), PACKET)
            resolve.assert_called_once_with(BACKUP)
        with urlopen(self.base + "diagnostics.json") as response:
            self.assertIsNone(response.headers.get("Access-Control-Allow-Origin"))
            info = json.load(response)
        self.assertIn("new-cdn.example", [i["host"] for i in info["issues"]])
        self.assertNotIn("secret", str(info))

    def test_emergency_cut_keeps_stremio_url_and_moves_media_sequence_forward(self):
        self.broadcasts.return_value = [provider.Broadcast("One", PRIMARY), provider.Broadcast("Two", SECONDARY)]
        primary = b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:30\n#EXTINF:4,\nmain.ts"
        alternate = b"#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:400\n#EXTINF:4,\nfallback.ts"
        pages = {PRIMARY: primary, SECONDARY: alternate, "https://hs.embedse.com/fallback.ts": PACKET,
                 "https://hs.embedse.com/main.ts": PACKET}

        def read(url, *args):
            if url not in pages:
                raise TimeoutError
            return pages[url]

        self.media.side_effect = read
        first, = self.get_json(f"stream/tv/{addon.event_id(self.game)}.json")["streams"]
        self.assertEqual(first["name"], "Watch Live")
        self.assertEqual(first["description"], self.game.name)
        with urlopen(first["url"]) as response:
            self.assertIn(b"SEQUENCE:30", response.read())
        del pages[PRIMARY]
        with urlopen(first["url"]) as response:
            body = response.read()
        self.assertIn(b"#EXT-X-DISCONTINUITY\n", body)
        self.assertIn(b"#EXT-X-MEDIA-SEQUENCE:31\n", body)
        with urlopen(urljoin(first["url"], body.decode().splitlines()[-1])) as response:
            self.assertEqual(response.read(), PACKET)
        with urlopen(self.base + "diagnostics.json") as response:
            report = json.load(response)
        self.assertEqual(report["playback"][0]["emergencySwitches"], 1)
        self.assertNotIn("fallback.ts", str(report))
        self.assertEqual(self.get_json(f"stream/tv/{addon.event_id(self.game)}.json")["streams"], [first])


class ChannelTests(unittest.TestCase):
    def test_segment_retry_uses_matching_variant_and_sequence_in_sliding_window(self):
        old = "https://hs.embedse.com/old.m3u8"
        new = "https://hs.embedse.com/new.m3u8"
        variant = b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1234\n"
        pages = {
            PRIMARY: variant + old.encode(),
            SECONDARY: variant + new.encode(),
            old: b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:81\n#EXTINF:6,\na\n#EXTINF:6,\nb",
            new: b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:82\n#EXTINF:6,\nc\n#EXTINF:6,\nd",
            "https://hs.embedse.com/b": b"invalid",
            "https://hs.embedse.com/c": PACKET,
        }
        channel = addon.Channel(PRIMARY, (BACKUP,))
        with (
            patch.object(addon, "read_media", side_effect=pages.__getitem__),
            patch.object(provider, "resolve", return_value=SECONDARY),
        ):
            name = channel.get(addon.INDEX)[1].decode().splitlines()[-1]
            segment = channel.get(name)[1].decode().splitlines()[-1]
            self.assertEqual(channel.get(segment), ("video/mp2t", PACKET))
            self.assertEqual(channel.url, SECONDARY)
            self.assertEqual(channel.get(name)[1].decode().splitlines()[3], segment)

    def test_refuses_to_substitute_wrong_segment_or_unknown_request(self):
        for sequence in (b"", b"#EXT-X-MEDIA-SEQUENCE:20\n"):
            channel = addon.Channel(PRIMARY, (BACKUP,))
            pages = {
                PRIMARY: b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:19\n#EXTINF:6,\na",
                SECONDARY: b"#EXTM3U\n" + sequence + b"#EXTINF:6,\nb",
                "https://hs.embedse.com/a": b"",
            }
            with (
                self.subTest(sequence=sequence),
                patch.object(addon, "read_media", side_effect=pages.__getitem__),
                patch.object(provider, "resolve", return_value=SECONDARY) as resolve,
            ):
                with self.assertRaises(KeyError):
                    channel.get("unknown.ts")
                resolve.assert_not_called()
                segment = channel.get(addon.INDEX)[1].decode().splitlines()[-1]
                with self.assertRaises(ValueError):
                    channel.get(segment)
                self.assertEqual(channel.url, PRIMARY)

    def test_simultaneous_failures_only_resolve_one_backup(self):
        channel = addon.Channel(PRIMARY, (BACKUP,))
        both = Barrier(2)

        def read(url):
            if url == PRIMARY:
                both.wait()
                raise TimeoutError
            return b"#EXTM3U\n#EXTINF:6,\nhttps://media.tiktokcdn.com/a"

        with (
            patch.object(addon, "read_media", side_effect=read),
            patch.object(provider, "resolve", return_value=SECONDARY) as resolve,
            ThreadPoolExecutor() as pool,
        ):
            a, b = pool.map(channel.get, [addon.INDEX, addon.INDEX])
            self.assertEqual(a, b)
            resolve.assert_called_once_with(BACKUP)
