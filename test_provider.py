"""Mirror and broadcast behavior using local fixtures only."""

import unittest
from unittest.mock import patch

import diagnostics
import provider
from schedule import Event

FIRST = "https://www.streameast.ga"
SECOND = "https://www.streameast.ch"
ORIGIN = "https://v2.streameast.ch"
GAME = Event("/nba/final/", "Blue vs Gold", "NBA", True)


def link(path, name, kind=""):
    return f"""<a href="{path}" class="stream-alt-item {kind}">
           <span class="stream-alt-free-badge"></span>
           <span class="stream-alt-name">{name}</span></a>"""


class ProviderTests(unittest.TestCase):
    def test_merge_keeps_preferred_order_and_defers_matching_backups(self):
        preferred = link(GAME.path + "1", "Server 1") + link(GAME.path + "2", "Blue")
        later = (link(GAME.path + "1", "  sERVER   1  ") + link(GAME.path + "2", "Gold")
                 + link(GAME.path + "7", "Late addition"))
        pages = {
            SECOND + GAME.path: (SECOND, preferred),
            FIRST + GAME.path: (FIRST, later),
            SECOND + GAME.path + "2": (SECOND, "blue"),
            FIRST + GAME.path + "2": (FIRST, "gold"),
            FIRST + GAME.path + "7": (FIRST, "late"),
        }
        streams = {preferred: "primary", later: "backup", "blue": "blue", "gold": "gold", "late": "late"}
        with (
            patch.object(provider.Visit, "page", side_effect=pages.__getitem__),
            patch.object(provider, "_native_url", side_effect=lambda host, html: streams[html]) as resolve,
        ):
            result = provider.broadcasts([SECOND, FIRST], GAME)

        self.assertEqual([(s.name, s.url) for s in result], [
            ("Server 1", "primary"), ("Blue", "blue"), ("Gold", "gold"), ("Late addition", "late"),
        ])
        self.assertEqual([option.origin for option in result[0].backups], [FIRST])
        self.assertNotIn(later, [call.args[1] for call in resolve.call_args_list])

    def test_distinct_labels_resolving_to_one_playlist_collapse(self):
        pages = {
            FIRST + GAME.path: (FIRST, link(GAME.path + "1", "Home")),
            SECOND + GAME.path: (SECOND, link(GAME.path + "1", "Away")),
        }
        url = "https://hs.embedse.com/live.m3u8?channel=one"
        with (
            patch.object(provider.Visit, "page", side_effect=pages.__getitem__),
            patch.object(provider, "_native_url", return_value=url),
        ):
            result = provider.broadcasts([FIRST, SECOND], GAME)
        self.assertEqual([(s.name, s.url) for s in result], [("Home", url)])
        self.assertEqual([option.origin for option in result[0].backups], [SECOND])

    def test_retry_unresolved_choice_on_alternate_mirror(self):
        page = link(GAME.path + "1", "Server 1")
        pages = {origin + GAME.path: (origin, page) for origin in (FIRST, SECOND)}
        with (
            patch.object(provider.Visit, "page", side_effect=pages.__getitem__),
            patch.object(provider, "_native_url", side_effect=lambda host, html: "live" if host == SECOND else None),
        ):
            result = provider.broadcasts([FIRST, SECOND], GAME)
        self.assertEqual([(s.name, s.url) for s in result], [("Server 1", "live")])

    def test_same_label_on_distinct_paths_keeps_both_feeds_selectable(self):
        pages = {
            FIRST + GAME.path: (FIRST, link(GAME.path + "1", "Local")),
            SECOND + GAME.path: (SECOND, link(GAME.path + "2", "Local")),
            SECOND + GAME.path + "2": (SECOND, "another"),
        }
        with (
            patch.object(provider.Visit, "page", side_effect=pages.__getitem__),
            patch.object(provider, "_native_url", side_effect=lambda host, html: host + "/live.m3u8"),
        ):
            result = provider.broadcasts([FIRST, SECOND], GAME)
        self.assertEqual([s.url for s in result], [FIRST + "/live.m3u8", SECOND + "/live.m3u8"])
        self.assertEqual(len({s.name.casefold() for s in result}), 2)

    def test_paid_only_menu_never_uses_default_player(self):
        page = '<div id="se-player-root"></div>' + link(GAME.path + "1", "Paid", "stream-alt-item-pro")
        with (
            patch.object(provider.Visit, "page", return_value=(FIRST, page)),
            patch.object(provider, "_native_url") as resolve,
        ):
            self.assertEqual(provider.broadcasts([FIRST], GAME), [])
            resolve.assert_not_called()

    def test_only_free_choices_on_this_event_and_one_failed_server(self):
        page = (link(GAME.path + "1", "Primary", "active") + link(GAME.path + "2", "TV &amp; HD")
                + link(GAME.path + "3", "Paid", "stream-alt-item-pro")
                + link("/nba/other/2", "Other game") + link(GAME.path + "4", "Offline"))

        def visit(url):
            if url.endswith("/4"):
                raise OSError
            return ORIGIN, {SECOND + GAME.path: page, ORIGIN + GAME.path + "2": "second"}[url]

        with patch.object(provider.Visit, "page", side_effect=visit), \
                patch.object(provider, "_native_url", side_effect=lambda host, text: "live" if text == "second" else None), \
                self.assertLogs("provider", level="WARNING"):
            self.assertEqual(provider.broadcasts([SECOND], GAME), [provider.Broadcast("TV & HD", "live")])

    def test_unrecognized_player_cannot_run(self):
        before = sum(row["count"] for row in diagnostics.snapshot())
        with patch.object(provider, "_library") as library:
            self.assertIsNone(provider._native_url(ORIGIN, '<iframe src="ClearKeyEmbed.php"></iframe>'))
            html = """<script src="/js/se-es-main.js"></script>
                   <script>var _seEsBoot = {"hs":"https://untrusted.invalid/path?private=hidden"};</script>"""
            self.assertIsNone(provider._native_url(ORIGIN, html))
            library.assert_not_called()
        rows = diagnostics.snapshot()
        self.assertGreaterEqual(sum(row["count"] for row in rows) - before, 2)
        self.assertIn("untrusted.invalid", [row["host"] for row in rows])
        self.assertNotIn("private=hidden", str(rows))

    def test_diagnostics_skip_hidden_sign_in_and_chat_frames(self):
        html = """
          <iframe src="https://auth.streamea.st/" style="display: none"></iframe>
          <iframe title="Live chat" src="https://chat.invalid/"></iframe>
          <iframe src="https://video.example/ClearKeyEmbed.php?private=hidden"></iframe>
        """
        with patch.object(diagnostics, "report") as report, patch.object(provider, "_library") as library:
            self.assertIsNone(provider._native_url(ORIGIN, html))
            self.assertEqual(report.call_args.args[0], "Unsupported protected player")
            self.assertIn("video.example", report.call_args.args[1])
            library.assert_not_called()
