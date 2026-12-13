"""Offline coverage of directory refresh, redirects, and schedule merging."""

import unittest
from unittest.mock import patch
from urllib.request import Request

import catalog
from schedule import Event

FIRST = "https://www.streameast.ga"
SECOND = "https://www.streameast.ch"
ORIGIN = "https://v2.streameast.ch"
ALIAS = "https://thestreameast.co.uk"
NBA = '<a href="/nba-streams/"></a>'


def directory(*mirrors):
    return "".join(f'<a class="mirror-site-card" href="{m}/"></a>' for m in mirrors)


def card(slug, name):
    return f'<div class="m-card"><a class="m-card__link" href="/nba/{slug}/" aria-label="{name}"></a></div>'


class CatalogTests(unittest.TestCase):
    def test_mirror_fallback_merges_all_sports_and_removes_locked_games(self):
        pages = {
            catalog.DIRECTORY: directory(FIRST, SECOND) + """
              <div class="match-card"><a class="match-title-link" href="/nba/paid/">Paid</a></div>
              <div class="match-card"><a class="match-title-link" href="/nba/final/">Blue vs Gold</a></div>""",
            SECOND + "/": NBA + '<a href="/new-sport-streams/"></a>',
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
                raise TimeoutError("offline")
            return ORIGIN, pages[url]

        with patch.object(catalog.Visit, "page", side_effect=visit), self.assertLogs("catalog", level="WARNING"):
            mirrors, games = catalog.discover()
        self.assertEqual(mirrors, [ORIGIN])
        self.assertEqual(games, [Event("/nba/final/", "Blue vs Gold", "NBA", True),
                                 Event("/new-sport/open/", "Open", "NEW SPORT", False)])

    def test_distinct_homepages_and_union_of_menus_in_preferred_order(self):
        pages = {
            catalog.DIRECTORY: (catalog.DIRECTORY, directory(FIRST, SECOND, ALIAS, FIRST)),
            FIRST + "/": (FIRST, NBA + card("a", "First") + card("b", "Extra")),
            SECOND + "/": (ORIGIN, NBA + card("a", "Preferred") + '<a href="/nhl-streams/"></a>'),
            ALIAS + "/": (ORIGIN, NBA),
            ORIGIN + "/nba-streams/": (ORIGIN, card("c", "Third")),
            ORIGIN + "/nhl-streams/": (ORIGIN, card("d", "Fourth").replace("/nba/", "/nhl/")),
        }
        with patch.object(catalog.Visit, "page", side_effect=pages.__getitem__) as fetch:
            mirrors, games = catalog.discover(SECOND)
            self.assertEqual(mirrors, [ORIGIN, FIRST])
            self.assertCountEqual([g.name for g in games], ["Preferred", "Extra", "Third", "Fourth"])
            self.assertCountEqual([call.args[0] for call in fetch.call_args_list], list(pages))

    def test_reloads_directory_and_retries_broken_sport_page_only_on_its_mirrors(self):
        pages = {
            catalog.DIRECTORY: (catalog.DIRECTORY, directory(FIRST, ALIAS, SECOND)),
            FIRST + "/": (FIRST, NBA),
            ALIAS + "/": (ALIAS, card("a", "First")),
            SECOND + "/": (ORIGIN, NBA),
            FIRST + "/nba-streams/": (FIRST, "<html>Missing</html>"),
            ORIGIN + "/nba-streams/": (ORIGIN, card("b", "Second")),
        }
        with patch.object(catalog.Visit, "page", side_effect=pages.__getitem__):
            self.assertEqual({g.name for g in catalog.discover()[1]}, {"First", "Second"})
            pages[catalog.DIRECTORY] = (catalog.DIRECTORY, directory(ALIAS))
            self.assertEqual(catalog.discover(), ([ALIAS], [Event("/nba/a/", "First", "NBA", False)]))
            with self.assertRaisesRegex(ValueError, "Preferred mirror"):
                catalog.discover(FIRST)

    def test_invalid_or_unlisted_responses_are_not_working_mirrors(self):
        pages = {
            catalog.DIRECTORY: (catalog.DIRECTORY, directory(FIRST, SECOND)),
            FIRST + "/": (FIRST, "Unavailable"),
            SECOND + "/": (ALIAS, NBA),
        }
        with (
            patch.object(catalog.Visit, "page", side_effect=pages.__getitem__),
            self.assertLogs("catalog"),
            self.assertRaisesRegex(ValueError, "No usable"),
        ):
            catalog.discover()

    def test_unresponsive_mirror_has_socket_timeout(self):
        visit = catalog.Visit([FIRST])
        with patch.object(visit.http, "open", side_effect=TimeoutError) as fetch, self.assertRaises(TimeoutError):
            visit.page(FIRST)
        fetch.assert_called_once_with(FIRST, timeout=catalog.SOCKET_TIMEOUT)

    def test_redirects_stay_on_directory_or_explicitly_listed_sites(self):
        visit = catalog.Visit([FIRST, SECOND])

        def redirect(src, dst):
            return visit.redirects.redirect_request(Request(src), None, 302, "", {}, dst)

        versioned = "https://v5.gostreameast.link/"
        self.assertEqual(redirect(catalog.DIRECTORY, versioned).full_url, versioned)
        self.assertEqual(redirect(FIRST, ORIGIN + "/").full_url, ORIGIN + "/")
        for source, target in (
            (FIRST, ALIAS), (FIRST, "https://example.org/"), (FIRST, "http://streameast.ga"),
            (FIRST, catalog.DIRECTORY), (catalog.DIRECTORY, FIRST), (FIRST, "https://user@streameast.ga"),
        ):
            with self.subTest(target=target), self.assertRaises(ValueError):
                redirect(source, target)
        with patch.object(visit.http, "open") as fetch, self.assertRaises(ValueError):
            visit.page(ALIAS)
        fetch.assert_not_called()

    def test_anonymous_intermediate_redirect_must_return_to_a_listed_site(self):
        follow = catalog.Visit([FIRST]).redirects.redirect_request
        intermediate = follow(Request(FIRST), None, 302, "", {}, "https://auth.streamea.st/")
        versioned = "https://v2.streameast.ga/"
        self.assertEqual(follow(intermediate, None, 302, "", {}, versioned).full_url, versioned)
        for target in (SECOND, "https://other.invalid/", "https://auth.streamea.st.other.invalid/"):
            with self.assertRaises(ValueError):
                follow(intermediate, None, 302, "", {}, target)
