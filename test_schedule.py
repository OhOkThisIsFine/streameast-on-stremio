import unittest

from schedule import Event, parse_directory, parse_mirror


class ScheduleTests(unittest.TestCase):
    def test_accepts_branded_aliases_on_directory_cards_only(self):
        valid = ["https://streameast.co.uk", "https://v11.thestreameast.com.au", "https://www.streameast.live"]
        invalid = [
            "https://www.streameast.co.uk.invalid", "https://www.streameast.ga@unrelated.org",
            "https://streameast.ga:9090", "https://anotherstreameast.ga", "https://v3.streameast.ga/path",
            "http://streameast.ga", "https://streameast.ga//", "https://www.streameast.Kr",
        ]
        links = "".join(f'<a class="mirror-site-card" href="{url}"></a>' for url in valid + invalid)
        links += f'<a class="mirror-site-card" href="{valid[0].upper()}/"></a>'
        event = f'<div class="match-card"><a href="{valid[1]}/nhl/live/" class="match-title-link">Game</a></div>'
        self.assertEqual(parse_directory(links + event), (valid, [Event("/nhl/live/", "Game", "NHL", False)]))

    def test_directory_tracks_sports_and_deduplicates_rotating_mirrors(self):
        live = """
            <div class="match-card" data-hot="1">
              <a href="https://www.streameast.ga/nba/bucks-1/" class="match-title-link">
                 Bucks &amp; <b>Grizzlies</b>
              </a>
              <div class="match-status-info"><span class="live-status-badge">LIVE</span></div>
            </div>
        """
        links, events = parse_directory(f"""
            <div class="mirror-site-card"><div class="mirror-link-content">
              <a href="https://www.streameast.ga/">GA</a>
              <a href="https://www.thestreameast.su/">SU</a>
              <a href="https://www.streameast.ga/">GA</a>
            </div></div>
            <div class="sports-category-area"><h2>NBA</h2>
              {live}{live.replace("streameast.ga", "thestreameast.su")}
            </div>
            <div class="sports-category-area">
              <h2>New league</h2>
              <div class="match-card">
                <a class="match-title-link" href="/new-league/game-2/">Game two</a>
                <div class="match-status-info">
                  <span class='today-status-badge time-convert' data-ts='1797120000'>Loading...</span>
                </div>
              </div>
            </div>
        """)
        self.assertEqual(links, ["https://www.streameast.ga", "https://www.thestreameast.su"])
        self.assertEqual(events, [
            Event("/nba/bucks-1/", "Bucks & Grizzlies", "NBA", True),
            Event("/new-league/game-2/", "Game two", "New league", False, 1797120000),
        ])

    def test_mirror_menu_and_cards(self):
        links, events = parse_mirror("""
            <a href="/soccer-streams/">Soccer</a><a href="/channels/">Channels</a>
            <a href="/other-events-streams/">Other</a><a href="/soccer-streams/">Soccer</a>
            <div class="m-card m-card--live m-card--hot" data-time="1797112800">
              <a class="m-card__link" href="/soccer/a-vs-b/" aria-label="A vs B"></a>
              <div><a href="/soccer-streams/">Sport</a></div>
            </div>
            <div class="m-card" data-time="invalid">
              <a class="m-card__link" href="/other-events/a-1/" aria-label="Final"></a>
            </div>
        """)
        self.assertEqual(links, ["/soccer-streams/", "/other-events-streams/"])
        self.assertEqual(events, [
            Event("/soccer/a-vs-b/", "A vs B", "SOCCER", True, 1797112800),
            Event("/other-events/a-1/", "Final", "OTHER EVENTS", False),
        ])

    def test_linked_event_cards_and_premium_only_games(self):
        _, events = parse_mirror("""
            <a class="m-card m-card--event" href="/boxing/pro/" data-pro-only="1">
              <span class="m-card__title">Premium</span>
            </a>
            <div class="m-card" data-pro-only="1">
              <a class="m-card__link" href="/nba/pro/" aria-label="Premium"></a>
            </div>
            <a class="m-card m-card--live m-card--hot m-card--brand m-card--event"
               href="/ufc/ufc-335-oliveira-vs-lopes/" data-mac-id="52488" data-time="1797112800">
              <div class="m-card__head">Live</div>
              <div class="m-card__body m-card__body--event">
                <span class="m-card__title">UFC 335: Oliveira vs. Lopes</span>
              </div>
            </a>
        """)
        self.assertEqual(events, [
            Event("/boxing/pro/", "Premium", "BOXING", False, premium=True),
            Event("/nba/pro/", "Premium", "NBA", False, premium=True),
            Event("/ufc/ufc-335-oliveira-vs-lopes/", "UFC 335: Oliveira vs. Lopes", "UFC", True, 1797112800),
        ])

    def test_ignore_unrelated_links_and_malformed_cards(self):
        self.assertEqual(parse_directory("""
            <a href="https://www.streameast.fi/">Footer</a>
            <div class="mirror-site-card">
              <a href="http://www.streameast.ga/">Insecure</a>
              <a href="https://www.streameast.ga.example.org/">External</a>
            </div>
        """), ([], []))
        for path in ("/nba/../", "//example.org/", "/nba/game/2", "/nba/game/?q", "https://example.org/nba/game/"):
            with self.subTest(path=path):
                self.assertEqual(parse_mirror(f"""
                    <div class="m-card"><a class="m-card__link" aria-label="Bad" href="{path}"></a></div>
                """), ([], []))
