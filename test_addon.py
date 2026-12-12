"""Exercise the Stremio HTTP contract without visiting any real mirrors."""

import json
import unittest
from threading import Thread
from unittest.mock import patch
from urllib.parse import quote, urljoin
from urllib.request import urlopen

import addon
import provider
from schedule import Event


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
        self.media.side_effect = {
            source: f"#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6,\n{segment}\n".encode(),
            segment: packet,
        }.__getitem__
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
        self.assertEqual(refreshed[0]["url"], stream["url"])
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
