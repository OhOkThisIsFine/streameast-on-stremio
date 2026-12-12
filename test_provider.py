"""Mirror and broadcast behavior using local fixtures only."""

import unittest
from unittest.mock import patch

import provider
from schedule import Event

FIRST = "https://www.streameast.ga"
SECOND = "https://www.streameast.ch"
ORIGIN = "https://v2.streameast.ch"
GAME = Event("/nba/final/", "Blue vs Gold", "NBA", True)


class ProviderTests(unittest.TestCase):
    def test_mirror_fallback_merges_all_sports_and_removes_locked_games(self):
        directory = f"""
          <div class="mirror-site-card"><a href="{FIRST}/"></a><a href="{SECOND}/"></a></div>
          <div class="match-card"><a class="match-title-link" href="/nba/paid/">Paid</a></div>
          <div class="match-card"><a class="match-title-link" href="/nba/final/">Blue vs Gold</a></div>
        """
        pages = {
            provider.DIRECTORY: directory,
            SECOND + "/": '<a href="/nba-streams/"></a><a href="/new-sport-streams/"></a>',
            ORIGIN + "/nba-streams/": """
              <div id="se-live-matches">
                <div class="m-card" data-pro-only="1">
                  <a class="m-card__link" href="/nba/paid/" aria-label="Paid"></a>
                </div>
                <div class="m-card m-card--live">
                  <a class="m-card__link" href="/nba/final/" aria-label="Blue vs Gold"></a>
                </div>
              </div>""",
            ORIGIN + "/new-sport-streams/": """
              <div id="se-live-matches"><a class="m-card" href="/new-sport/open/">
                <span class="m-card__title">Open</span></a></div>""",
        }

        def visit(url):
            if url == FIRST + "/":
                raise OSError("offline")
            return ORIGIN, pages[url]

        with patch.object(provider.Visit, "page", side_effect=visit) as fetch:
            with self.assertLogs("provider", level="WARNING"):
                mirrors, games = provider.discover()
            self.assertEqual(mirrors[0], ORIGIN)
            self.assertEqual(games, [GAME, Event("/new-sport/open/", "Open", "NEW SPORT", False)])
            fetch.reset_mock()
            provider.discover(SECOND)
            self.assertNotIn(FIRST + "/", [call.args[0] for call in fetch.call_args_list])
            with self.assertRaises(ValueError):
                provider.discover("https://unlisted.invalid")

    def test_only_free_choices_on_this_event_and_one_failed_server(self):
        def link(path, name, kind=""):
            return f"""<a href="{path}" class="stream-alt-item {kind}">
                   <span class="stream-alt-free-badge"></span>
                   <span class="stream-alt-name">{name}</span></a>"""

        page = (link(GAME.path + "1", "Primary", "active") + link(GAME.path + "2", "TV &amp; HD")
                + link(GAME.path + "3", "Paid", "stream-alt-item-pro")
                + link("/nba/other/2", "Other game") + link(GAME.path + "4", "Offline"))

        def visit(url):
            if url.endswith("/4"):
                raise OSError
            return ORIGIN, {FIRST + GAME.path: page, ORIGIN + GAME.path + "2": "second"}[url]

        with patch.object(provider.Visit, "page", side_effect=visit), \
                patch.object(provider, "_native_url", side_effect=lambda host, text: "live" if text == "second" else None), \
                self.assertLogs("provider", level="WARNING"):
            self.assertEqual(provider.broadcasts([FIRST], GAME), [provider.Broadcast("TV & HD", "live")])

    def test_unrecognized_player_cannot_run(self):
        with patch.object(provider, "_library") as library:
            self.assertIsNone(provider._native_url(ORIGIN, '<iframe src="ClearKeyEmbed.php"></iframe>'))
            html = """<script src="/js/se-es-main.js"></script>
                   <script>var _seEsBoot = {"hs":"https://untrusted.invalid"};</script>"""
            self.assertIsNone(provider._native_url(ORIGIN, html))
            library.assert_not_called()
