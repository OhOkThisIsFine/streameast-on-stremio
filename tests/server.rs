//! Exercise Stremio's wire format via a private ephemeral listener and in-memory feeds.
#![cfg(feature = "desktop")]

#[path = "support/background.rs"]
mod background;

use anyhow::{Result, bail};
use reqwest::{
    Method,
    blocking::{Client, Response},
};
use serde_json::Value;
use std::{
    collections::HashSet,
    io::{BufRead, BufReader},
    net::{Ipv4Addr, TcpListener},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};
use streameast::{
    buffer::Loader,
    catalog::SOCKET_TIMEOUT,
    provider::Broadcast,
    schedule::Event,
    server::{Server, Source},
};

const ORIGIN: &str = "https://hs.embedse.com";
const INDEX: &str = "https://hs.embedse.com/game.m3u8?private=playlist";
const SEGMENT: &str = "https://media.tiktokcdn.com/one.image?private=segment";
const PATH: &str = "/stream/tv/streameast%3Anba%3Afinals-1.json";
const META: &str = "/meta/tv/streameast%3Anba%3Afinals-1.json";

type Gate = (mpsc::Sender<()>, mpsc::Receiver<()>);

#[derive(Default)]
struct Fixture {
    hidden: AtomicBool,
    stale_mirror: AtomicBool,
    offline: AtomicBool,
    schedule: Mutex<Option<Gate>>,
    empty: AtomicBool,
    first: Mutex<Option<Gate>>,
    gate: Mutex<Option<Gate>>,
    ended: AtomicBool,
    ended_read: Mutex<Option<mpsc::Sender<()>>>,
    only_preview: AtomicBool,
    instant_expiry: AtomicBool,
    lookups: AtomicUsize,
    reads: AtomicUsize,
}

impl Source for Fixture {
    fn discover(&self) -> Result<(Vec<String>, Vec<Event>)> {
        let schedule = self.schedule.lock().unwrap().take();
        if let Some((started, release)) = schedule {
            started.send(())?;
            release.recv_timeout(SOCKET_TIMEOUT)?;
        }
        if self.offline.load(Ordering::Relaxed) {
            bail!("upstream failure at {INDEX}")
        }
        let mut premium = Event::new("/tennis/final/", "Premium final", "Tennis", true);
        premium.premium = true;
        let mut games = vec![
            premium,
            Event::new("/mlb/game-2/", "Aces vs Owls", "Baseball", false),
            Event::new("/ufc/main/", "UFC Fight Night", "UFC", true),
            Event::new("/nba/game-2/", "Heat vs. Knicks", "NBA", true),
        ];
        if !self.hidden.load(Ordering::Relaxed) {
            games.push(Event::new(
                "/nba/finals-1/",
                "Blue Jays vs. A & B",
                "NBA",
                true,
            ));
        }
        let mirror = if self.stale_mirror.load(Ordering::Relaxed) {
            "https://expired.invalid"
        } else {
            ORIGIN
        };
        Ok((vec![mirror.to_owned()], games))
    }

    fn broadcasts(&self, mirrors: &[String], game: &Event) -> Result<Vec<Broadcast>> {
        anyhow::ensure!(mirrors == [ORIGIN], "Obsolete mirror");
        assert!(matches!(
            game.path.as_str(),
            "/nba/finals-1/" | "/nba/game-2/" | "/ufc/main/" | "/mlb/game-2/"
        ));
        self.lookups.fetch_add(1, Ordering::Relaxed);
        let empty = self.empty.load(Ordering::Relaxed);
        let first = self.first.lock().unwrap().take();
        if let Some((started, release)) = first {
            started.send(())?;
            release.recv_timeout(SOCKET_TIMEOUT)?;
        }
        if self.offline.load(Ordering::Relaxed) {
            bail!("broadcast failure at {INDEX}")
        }
        if empty {
            return Ok(Vec::new());
        }
        Ok(vec![Broadcast {
            name: "Main".into(),
            url: INDEX.into(),
            backups: vec![],
        }])
    }

    fn progressive(
        &self,
        mirrors: &[String],
        game: &Event,
        ready: &(dyn Fn(Broadcast) + Sync),
    ) -> Result<Vec<Broadcast>> {
        let mut choices = self.broadcasts(mirrors, game)?;
        let gate = self.gate.lock().unwrap().take();
        if let Some((started, finish)) = gate {
            ready(choices[0].clone());
            started.send(())?;
            finish.recv_timeout(SOCKET_TIMEOUT)?;
            if !self.only_preview.load(Ordering::Relaxed) {
                choices.push(Broadcast {
                    name: "Backup".into(),
                    url: format!("{ORIGIN}/backup.m3u8").into(),
                    backups: vec![],
                });
            }
        }
        Ok(choices)
    }
}

fn segment() -> Vec<u8> {
    let mut data = [0; 188];
    data[0] = 0x47;
    // Cross tiny_http's default 32 KiB threshold with whole transport packets.
    data.repeat(32768 / data.len() + 1)
}

impl Loader for Fixture {
    fn read(&self, url: &str, _stop: &AtomicBool, _budget: Option<usize>) -> Result<Vec<u8>> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        match url {
            INDEX | "https://hs.embedse.com/backup.m3u8" => {
                // One nanosecond is the smallest positive Duration. Keep the
                // normal request budget while making the media window expire.
                let (sequence, duration) = if self.instant_expiry.load(Ordering::Relaxed) {
                    (43, "0.000000001")
                } else {
                    (42, "6")
                };
                let mut playlist = format!(
                    "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:{sequence}\n#EXTINF:{duration},\n{SEGMENT}\n"
                );
                if url == INDEX && self.ended.load(Ordering::Relaxed) {
                    playlist.push_str("#EXT-X-ENDLIST\n");
                    if let Some(read) = self.ended_read.lock().unwrap().take() {
                        read.send(())?;
                    }
                }
                Ok(playlist.into_bytes())
            }
            SEGMENT => Ok(segment()),
            _ => bail!("Unexpected resource"),
        }
    }
}

fn client() -> Client {
    Client::builder().no_proxy().build().unwrap()
}

struct Local {
    fixture: Arc<Fixture>,
    server: Server,
    worker: Option<thread::JoinHandle<Result<()>>>,
    base: String,
    client: Client,
}

impl Local {
    fn start() -> Self {
        Self::configured(Arc::new(Fixture::default()), false)
    }

    fn configured(fixture: Arc<Fixture>, background: bool) -> Self {
        let server = Server::with_source(0, fixture.clone(), fixture.clone()).unwrap();
        let server = if background {
            server.with_background_catalog()
        } else {
            server
        };
        Self::serve(fixture, server)
    }

    fn serve(fixture: Arc<Fixture>, server: Server) -> Self {
        let worker = server.clone();
        let base = format!("http://127.0.0.1:{}", server.port());
        Self {
            fixture,
            server,
            worker: Some(thread::spawn(move || worker.serve())),
            base,
            client: client(),
        }
    }

    fn get(&self, path: &str) -> Response {
        assert!(path.starts_with('/'));
        self.client
            .get(format!("{}{path}", self.base))
            .send()
            .unwrap()
    }

    fn json(&self, path: &str) -> Value {
        let response = self.get(path).error_for_status().unwrap();
        assert_eq!(response.headers()["content-type"], "application/json");
        assert_eq!(response.headers()["cache-control"], "no-store");
        if path != "/diagnostics.json" {
            assert_eq!(response.headers()["access-control-allow-origin"], "*");
        }
        serde_json::from_slice(&response.bytes().unwrap()).unwrap()
    }

    fn selection(&self) -> String {
        let result = self.json(PATH);
        let streams = result["streams"].as_array().unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0]["name"], "Watch Live");
        assert_eq!(streams[0]["description"], "Blue Jays vs. A & B");
        assert_eq!(streams[0]["behaviorHints"]["notWebReady"], true);
        assert!(streams[0].get("externalUrl").is_none());
        assert!(!result.to_string().contains("private="));
        streams[0]["url"]
            .as_str()
            .unwrap()
            .strip_prefix(&self.base)
            .unwrap()
            .to_owned()
    }

    fn hold_first_source(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (started, seen) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        *self.fixture.first.lock().unwrap() = Some((started, wait));
        (seen, release)
    }

    fn wait_for_lookup(&self, ready: impl Fn(&Value) -> bool) {
        let start = std::time::Instant::now();
        loop {
            let report = self.json("/diagnostics.json");
            if ready(&report["lookups"][0]) {
                return;
            }
            assert!(start.elapsed() < SOCKET_TIMEOUT, "{report}");
        }
    }

    fn play_while_pending(&self, path: &str, release: mpsc::Sender<()>) -> Response {
        thread::scope(|scope| {
            let player = scope.spawn(|| self.get(path));
            self.wait_for_lookup(|lookup| lookup["waitingForSource"] == true);
            // The player must not hold the catalog lock or start a second lookup.
            assert_eq!(self.selection(), path);
            assert_eq!(self.fixture.lookups.load(Ordering::Relaxed), 1);
            assert_eq!(self.fixture.reads.load(Ordering::Relaxed), 0);
            release.send(()).unwrap();
            player.join().unwrap()
        })
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.server.shutdown();
        self.worker.take().unwrap().join().unwrap().unwrap();
    }
}

#[test]
fn catalog_search_escaped_poster_and_one_live_choice() {
    let local = Local::start();
    let manifest = local.json("/manifest.json");
    assert_eq!(manifest["id"], "local.streameast.sports");
    assert_eq!(
        manifest["resources"],
        serde_json::json!(["catalog", "meta", "stream"])
    );
    let catalog = local.json("/catalog/tv/sports/search=blue+jays.json");
    let metas = catalog["metas"].as_array().unwrap();
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0]["name"], "NBA · LIVE · Blue Jays vs. A & B");
    assert_eq!(metas[0]["description"], "NBA · LIVE · Blue Jays vs. A & B");
    let meta = local.json(META);
    assert_eq!(meta["meta"], metas[0]);
    let poster = local.get(
        metas[0]["poster"]
            .as_str()
            .unwrap()
            .strip_prefix(&local.base)
            .unwrap(),
    );
    assert_eq!(poster.headers()["content-type"], "image/svg+xml");
    assert!(poster.text().unwrap().contains("A &amp; B"));
    let stream = local.selection();
    assert_eq!(stream, local.selection());
    local.wait_for_lookup(|lookup| lookup["complete"] == true);
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
    assert_eq!(local.fixture.reads.load(Ordering::Relaxed), 0);
}

#[test]
fn browsing_with_lazy_live_sources_allocates_no_readers_and_keeps_playback() {
    let fixture = Arc::new(Fixture::default());
    fixture.stale_mirror.store(true, Ordering::Relaxed);
    let server = Server::with_source(0, fixture.clone(), fixture.clone())
        .unwrap()
        .with_lazy_live_sources();
    let local = Local::serve(fixture, server);
    local.json(META);
    let path = local.selection();
    local.json("/meta/tv/streameast:ufc:main.json");
    local.json("/stream/tv/streameast:ufc:main.json");
    // The player can reuse the original URL after a catalog refresh, without reopening the card.
    local.fixture.stale_mirror.store(false, Ordering::Relaxed);
    local.json("/catalog/tv/sports.json");
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 0);
    let page = local.get(&path).error_for_status().unwrap().text().unwrap();
    let clip = path.replace("index.m3u8", page.lines().last().unwrap());
    assert_eq!(local.get(&clip).bytes().unwrap(), segment());
    local.json("/catalog/tv/sports.json");
    local.json("/meta/tv/streameast:nba:game-2.json");
    assert_eq!(local.selection(), path);
    assert_eq!(local.get(&clip).bytes().unwrap(), segment());
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
}

#[test]
fn lazy_upcoming_checks_keep_the_url_without_holding_a_player() {
    let fixture = Arc::new(Fixture::default());
    let server = Server::with_source(0, fixture.clone(), fixture.clone())
        .unwrap()
        .with_lazy_live_sources();
    let local = Local::serve(fixture, server);
    let upcoming = "/stream/tv/streameast:mlb:game-2.json";
    let response = local.json(upcoming);
    assert_eq!(local.json(upcoming), response);
    let lookup = &local.json("/diagnostics.json")["lookups"][0];
    let first = lookup["firstSourceSeconds"].as_f64().unwrap();
    assert!(first <= lookup["allSourcesSeconds"].as_f64().unwrap());
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
    let path = response["streams"][0]["url"]
        .as_str()
        .unwrap()
        .strip_prefix(&local.base)
        .unwrap();
    // No catalog refresh. Playback must open a new player for the saved URL.
    assert!(local.get(path).status().is_success());
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 2);
    assert!(local.get(path).status().is_success());
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 2);
}

#[test]
fn lazy_catalog_refresh_releases_unplayed_sources_and_preserves_the_saved_url() {
    let fixture = Arc::new(Fixture::default());
    let server = Server::with_source(0, fixture.clone(), fixture.clone())
        .unwrap()
        .with_lazy_live_sources();
    let local = Local::serve(fixture, server);
    // Even lazy clients must resolve an upcoming game before offering it.
    let stream = local.json("/stream/tv/streameast:mlb:game-2.json");
    let path = stream["streams"][0]["url"]
        .as_str()
        .unwrap()
        .strip_prefix(&local.base)
        .unwrap();
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
    local.json("/catalog/tv/sports.json");
    assert_eq!(
        local.json("/diagnostics.json")["lookups"][0]["complete"],
        false
    );
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
    // Reuse the exact player URL, without asking for streams again.
    let page = local.get(path).error_for_status().unwrap().text().unwrap();
    assert!(page.starts_with("#EXTM3U\n"));
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 2);
}

#[test]
fn expiry_releases_players_without_refresh_and_reopens_the_saved_url() {
    for (lazy, preview) in [(false, false), (false, true), (true, false), (true, true)] {
        let fixture = Arc::new(Fixture::default());
        fixture.instant_expiry.store(true, Ordering::Relaxed);
        let mut server = Server::with_source(0, fixture.clone(), fixture.clone()).unwrap();
        if lazy {
            server = server.with_lazy_live_sources();
        }
        let (started, seen) = mpsc::channel();
        let (finish, wait) = mpsc::channel();
        if preview {
            *fixture.gate.lock().unwrap() = Some((started, wait));
        }
        let local = Local::serve(fixture, server);
        let path = local.selection();
        assert!(local.get(&path).status().is_success());
        if preview {
            seen.recv_timeout(SOCKET_TIMEOUT).unwrap();
            let report = local.json("/diagnostics.json");
            assert_eq!(report["playback"][0]["sourceCount"], 1);
            assert_eq!(report["lookups"][0]["complete"], false);
            finish.send(()).unwrap();
        }
        let start = std::time::Instant::now();
        loop {
            let report = local.json("/diagnostics.json");
            if report["playback"] == serde_json::json!([]) {
                assert_eq!(report["lookups"][0]["complete"], false);
                assert_eq!(report["catalogRequests"], 0);
                break;
            }
            assert!(start.elapsed() < SOCKET_TIMEOUT, "{report}");
        }
        local.fixture.instant_expiry.store(false, Ordering::Relaxed);
        assert!(local.get(&path).status().is_success());
        assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 2);
    }
}

#[test]
fn ended_preview_waits_for_discovery_before_accepting_a_finished_game() {
    for only_preview in [false, true] {
        let local = Local::start();
        local.fixture.ended.store(true, Ordering::Relaxed);
        local
            .fixture
            .only_preview
            .store(only_preview, Ordering::Relaxed);
        let (started, seen) = mpsc::channel();
        let (finish, wait) = mpsc::channel();
        let (read, read_preview) = mpsc::channel();
        *local.fixture.ended_read.lock().unwrap() = Some(read);
        *local.fixture.gate.lock().unwrap() = Some((started, wait));
        let path = local.selection();
        seen.recv_timeout(SOCKET_TIMEOUT).unwrap();
        thread::scope(|scope| {
            let player = scope.spawn(|| local.get(&path));
            read_preview.recv_timeout(SOCKET_TIMEOUT).unwrap();
            finish.send(()).unwrap();
            let page = player
                .join()
                .unwrap()
                .error_for_status()
                .unwrap()
                .text()
                .unwrap();
            assert_eq!(page.contains("#EXT-X-ENDLIST"), only_preview);
        });
    }
}

#[test]
fn live_card_returns_a_playable_local_link_before_the_first_source() {
    let local = Local::start();
    let (seen, release) = local.hold_first_source();
    local.json("/catalog/tv/sports.json");
    local.json(META);
    seen.recv_timeout(SOCKET_TIMEOUT).unwrap();
    let path = local.selection();
    let lookup = &local.json("/diagnostics.json")["lookups"][0];
    assert!(lookup["firstSourceSeconds"].is_null());
    assert_eq!(lookup["complete"], false);
    let response = local.play_while_pending(&path, release);
    let page = response.error_for_status().unwrap().text().unwrap();
    assert!(page.starts_with("#EXTM3U\n"));
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
}

#[test]
fn missing_game_keeps_its_live_url_while_discovery_is_running() {
    let local = Local::start();
    let (seen, release) = local.hold_first_source();
    let path = local.selection();
    seen.recv_timeout(SOCKET_TIMEOUT).unwrap();

    local.fixture.hidden.store(true, Ordering::Relaxed);
    local.json("/catalog/tv/sports.json");
    release.send(()).unwrap();
    local.wait_for_lookup(|lookup| lookup["complete"] == true);
    assert!(local.get(&path).status().is_success());
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
}

#[test]
fn missing_game_loses_idle_and_deferred_urls() {
    for (lazy, lookups) in [(false, 1), (true, 0)] {
        let fixture = Arc::new(Fixture::default());
        let mut server = Server::with_source(0, fixture.clone(), fixture.clone()).unwrap();
        if lazy {
            server = server.with_lazy_live_sources();
        }
        let local = Local::serve(fixture, server);
        let path = local.selection();
        if !lazy {
            local.wait_for_lookup(|lookup| lookup["complete"] == true);
        }
        local.fixture.hidden.store(true, Ordering::Relaxed);
        local.json("/catalog/tv/sports.json");
        assert_eq!(local.get(&path).status(), 404);
        assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), lookups);
    }
}

#[test]
fn ufc_card_and_playback_do_not_wait_for_the_last_mirror() {
    let local = Local::start();
    let (started, seen) = mpsc::channel();
    let (finish, wait) = mpsc::channel();
    *local.fixture.gate.lock().unwrap() = Some((started, wait));
    local.json("/catalog/tv/sports.json");
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 0);
    local.json("/meta/tv/streameast:ufc:main.json");
    seen.recv_timeout(SOCKET_TIMEOUT).unwrap();
    let stream = || local.json("/stream/tv/streameast:ufc:main.json")["streams"][0].clone();
    let link = stream();
    assert_eq!(link["name"], "Watch Live");
    assert_eq!(stream(), link);
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
    assert_eq!(local.fixture.reads.load(Ordering::Relaxed), 0);
    let path = link["url"]
        .as_str()
        .unwrap()
        .strip_prefix(&local.base)
        .unwrap();
    let page = local.get(path).error_for_status().unwrap().text().unwrap();
    let clip = path.replace("index.m3u8", page.lines().last().unwrap());
    assert_eq!(local.get(&clip).bytes().unwrap(), segment());
    let report = local.json("/diagnostics.json");
    assert_eq!(report["lookups"][0]["complete"], false);
    assert_eq!(report["playback"][0]["sourceCount"], 1);
    finish.send(()).unwrap();
    let start = std::time::Instant::now();
    loop {
        let status = local.json("/diagnostics.json");
        if status["playback"][0]["sourceCount"] == 2 {
            assert_eq!(status["playback"][0]["activeSource"], 1);
            assert_eq!(status["playback"][0]["emergencySwitches"], 0);
            break;
        }
        assert!(start.elapsed() < SOCKET_TIMEOUT);
    }
    assert_eq!(local.get(&clip).bytes().unwrap(), segment());
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
}

#[test]
fn pending_playback_ends_cleanly_when_discovery_is_empty_or_fails() {
    for failed in [false, true] {
        let local = Local::start();
        local.json("/catalog/tv/sports.json");
        local.fixture.offline.store(failed, Ordering::Relaxed);
        local.fixture.empty.store(!failed, Ordering::Relaxed);
        let (seen, release) = local.hold_first_source();
        // Stremio can ask for streams without first fetching details.
        let path = local.selection();
        seen.recv_timeout(SOCKET_TIMEOUT).unwrap();
        let response = local.play_while_pending(&path, release);
        assert_eq!(response.status(), 502);
        assert!(!response.text().unwrap().contains("private="));
        assert_eq!(local.json(PATH)["streams"], serde_json::json!([]));
        assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
        local.fixture.offline.store(false, Ordering::Relaxed);
        local.fixture.empty.store(false, Ordering::Relaxed);
        local.json(META);
        assert_eq!(local.selection(), path);
        assert!(local.get(&path).status().is_success());
        assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 2);
    }
}

#[test]
fn desktop_saved_url_retries_an_empty_lookup_after_catalog_refresh() {
    let local = Local::start();
    local.fixture.empty.store(true, Ordering::Relaxed);
    let (seen, release) = local.hold_first_source();
    let path = local.selection();
    seen.recv_timeout(SOCKET_TIMEOUT).unwrap();
    release.send(()).unwrap();
    local.wait_for_lookup(|lookup| lookup["complete"] == true);
    assert_eq!(local.get(&path).status(), 502);

    local.fixture.empty.store(false, Ordering::Relaxed);
    local.json("/catalog/tv/sports.json");
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
    // A saved URL bypasses the metadata and stream routes.
    assert!(local.get(&path).status().is_success());
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 2);
}

#[test]
fn saved_url_recovers_when_the_empty_lookup_finishes_after_refresh() {
    for waiting in [false, true] {
        let local = Local::start();
        local.fixture.empty.store(true, Ordering::Relaxed);
        let (seen, release) = local.hold_first_source();
        let path = local.selection();
        seen.recv_timeout(SOCKET_TIMEOUT).unwrap();
        local.fixture.empty.store(false, Ordering::Relaxed);
        local.json("/catalog/tv/sports.json");
        let reply = if waiting {
            local.play_while_pending(&path, release)
        } else {
            release.send(()).unwrap();
            local.wait_for_lookup(|lookup| lookup["complete"] == true);
            local.get(&path)
        };
        assert!(reply.status().is_success());
        assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 2);
    }
}

#[test]
fn schedule_refresh_rechecks_empty_and_unplayed_links() {
    let local = Local::start();
    local.fixture.empty.store(true, Ordering::Relaxed);
    local.json(META);
    local.wait_for_lookup(|lookup| lookup["complete"] == true);
    assert_eq!(local.json(PATH)["streams"], serde_json::json!([]));
    local.fixture.empty.store(false, Ordering::Relaxed);
    local.json("/catalog/tv/sports.json");
    let key = local.selection();
    assert_eq!(local.selection(), key);
    local.wait_for_lookup(|lookup| lookup["complete"] == true);
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 2);
    local.json("/catalog/tv/sports.json");
    assert_eq!(local.selection(), key);
    local.wait_for_lookup(|lookup| lookup["complete"] == true);
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 3);
}

#[test]
fn one_named_stream_per_game_even_when_a_league_has_multiple_games() {
    let local = Local::start();
    let mut urls = HashSet::new();
    for (sport, count) in [("UFC", 1), ("NBA", 2)] {
        let catalog = local.json(&format!("/catalog/tv/sports/search={sport}.json"));
        let games = catalog["metas"].as_array().unwrap();
        assert_eq!(games.len(), count);
        for game in games {
            let id = game["id"].as_str().unwrap();
            let title = game["name"]
                .as_str()
                .unwrap()
                .strip_prefix(&format!("{sport} · LIVE · "))
                .unwrap();
            let response = local.json(&format!("/stream/tv/{id}.json"));
            let streams = response["streams"].as_array().unwrap();
            assert_eq!(streams.len(), 1);
            assert_eq!(streams[0]["name"], "Watch Live");
            assert_eq!(streams[0]["description"], title);
            assert!(urls.insert(streams[0]["url"].as_str().unwrap().to_owned()));
        }
    }
    assert_eq!(local.fixture.reads.load(Ordering::Relaxed), 0);
}

#[test]
fn upcoming_game_with_a_link_is_not_labeled_live() {
    let local = Local::start();
    let card = local.json("/meta/tv/streameast:mlb:game-2.json");
    assert_eq!(card["meta"]["name"], "Baseball · Upcoming · Aces vs Owls");
    assert_eq!(
        card["meta"]["description"],
        "Baseball · Upcoming · Aces vs Owls"
    );
    let response = local.json("/stream/tv/streameast:mlb:game-2.json");
    assert_eq!(response["streams"][0]["name"], "StreamEast");
    assert_eq!(response["streams"][0]["description"], "Aces vs Owls");
}

#[test]
fn premium_and_unknown_requests_do_not_resolve_upstream_links() {
    let local = Local::start();
    local.json("/meta/tv/streameast:tennis:final.json");
    assert_eq!(
        local.json("/stream/tv/streameast:tennis:final.json")["streams"],
        serde_json::json!([])
    );
    assert_eq!(
        local.json("/diagnostics.json")["lookups"],
        serde_json::json!([])
    );
    assert!(local.json("/meta/tv/streameast:nba:gone.json")["meta"].is_null());
    assert_eq!(
        local.json("/stream/tv/streameast:nba:gone.json")["streams"],
        serde_json::json!([])
    );
    for path in [
        "/live/abc/index.m3u8",
        "/live/abc/outside.ts",
        "/stream/tv/streameast%3Anba%2Felsewhere.json",
        "/unknown.json",
    ] {
        assert_eq!(local.get(path).status(), 404);
    }
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 0);
    assert_eq!(local.fixture.reads.load(Ordering::Relaxed), 0);
    local.fixture.offline.store(true, Ordering::Relaxed);
    let response = local.get("/catalog/tv/sports.json");
    assert_eq!(response.status(), 502);
    assert!(!response.text().unwrap().contains("private="));
}

#[test]
fn background_schedule_preloads_and_serves_games_during_a_refresh() {
    let fixture = Arc::new(Fixture::default());
    let (started, seen) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    *fixture.schedule.lock().unwrap() = Some((started, wait));
    let local = Local::configured(fixture, true);
    seen.recv_timeout(SOCKET_TIMEOUT).unwrap();
    assert_eq!(local.json("/diagnostics.json")["catalogRequests"], 0);
    assert_eq!(local.json("/manifest.json")["name"], "StreamEast");
    release.send(()).unwrap();
    // A metadata request joins the initial fetch before the next one is held.
    assert!(!local.json(META)["meta"].is_null());
    let (started, seen) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    *local.fixture.schedule.lock().unwrap() = Some((started, wait));
    let games = local.json("/catalog/tv/sports.json");
    seen.recv_timeout(SOCKET_TIMEOUT).unwrap();
    assert_eq!(games["metas"].as_array().unwrap().len(), 5);
    let search = local.json("/catalog/tv/sports/search=blue+jays.json");
    assert_eq!(search["metas"].as_array().unwrap().len(), 1);
    let report = local.json("/diagnostics.json");
    assert_eq!(report["games"], 5);
    assert_eq!(report["catalogRequests"], 2);
    release.send(()).unwrap();
}

#[test]
fn head_preflight_and_private_diagnostics() {
    let local = Local::start();
    let url = format!("{}/manifest.json", local.base);
    let head = local.client.head(&url).send().unwrap();
    let get = local.get("/manifest.json");
    assert_eq!(
        head.headers()["content-length"],
        get.headers()["content-length"]
    );
    assert!(head.bytes().unwrap().is_empty());
    let preflight = local.client.request(Method::OPTIONS, url).send().unwrap();
    assert_eq!(preflight.status(), 204);
    assert_eq!(preflight.headers()["access-control-allow-origin"], "*");
    let diag = local.get("/diagnostics.json?x=2");
    assert!(!diag.headers().contains_key("access-control-allow-origin"));
    let report = local.json("/diagnostics.json");
    assert_eq!(report["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["workerPort"], local.server.port());
    assert_eq!(report["playback"], serde_json::json!([]));
}

#[test]
fn catalog_refresh_and_card_reopen_preserve_retired_segments() {
    let local = Local::start();
    let path = local.selection();
    let page = local.get(&path).error_for_status().unwrap().text().unwrap();
    let clip = path.replace("index.m3u8", page.lines().last().unwrap());
    assert_eq!(local.get(&clip).bytes().unwrap(), segment());

    // Slide to the shortest possible window. Expiry clears the delivery
    // clock while the previous segment still has its original lifetime.
    local.fixture.instant_expiry.store(true, Ordering::Relaxed);
    let next = local.get(&path).error_for_status().unwrap().text().unwrap();
    assert_ne!(page.lines().last(), next.lines().last());
    let start = std::time::Instant::now();
    loop {
        let report = local.json("/diagnostics.json");
        if report["playback"][0]["estimatedBufferSeconds"] == 0.0 {
            break;
        }
        assert!(start.elapsed() < SOCKET_TIMEOUT, "{report}");
    }

    local.json("/catalog/tv/sports.json");
    local.json(META);
    assert_eq!(local.selection(), path);
    assert_eq!(local.get(&clip).bytes().unwrap(), segment());
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
}

#[test]
fn native_hls_keeps_playing_across_catalog_changes() {
    let local = Local::start();
    let stream = local.selection();
    let response = local.get(&stream).error_for_status().unwrap();
    assert_eq!(
        response.headers()["content-type"],
        "application/vnd.apple.mpegurl"
    );
    let body = response.text().unwrap();
    assert!(!body.contains("private="));
    assert!(body.starts_with("#EXTM3U\n"));
    let name = body.lines().find(|line| line.ends_with(".ts")).unwrap();
    let path = stream.replace("index.m3u8", name);
    let head = local
        .client
        .head(format!("{}{path}", local.base))
        .send()
        .unwrap();
    let stats = &local.json("/diagnostics.json")["playback"][0];
    assert_eq!(stats["deliveredBytes"], 0);
    assert_eq!(stats["estimatedBufferSeconds"], 0.0);
    assert!(stats["lastDeliverySecondsAgo"].is_null());
    let clip = local.get(&path).error_for_status().unwrap();
    assert_eq!(clip.headers()["content-type"], "video/mp2t");
    let media = segment();
    assert_eq!(clip.content_length(), Some(media.len() as u64));
    assert_eq!(
        head.headers()["content-length"],
        clip.headers()["content-length"]
    );
    assert!(head.bytes().unwrap().is_empty());
    assert_eq!(clip.bytes().unwrap(), media);
    assert_eq!(local.selection(), stream);
    assert_eq!(local.fixture.lookups.load(Ordering::Relaxed), 1);
    local.fixture.hidden.store(true, Ordering::Relaxed);
    local.json("/catalog/tv/sports.json");
    assert_eq!(local.get(&path).bytes().unwrap(), media);
    let report = local.json("/diagnostics.json");
    assert_eq!(report["playback"][0]["activeSource"], 1);
    assert_eq!(report["playback"][0]["deliveredBytes"], media.len());
    assert!(!report.to_string().contains("private="));
}

fn worker_command() -> Command {
    if cfg!(target_os = "android") {
        // build-android.ps1 copies the worker next to the suite on the device.
        background::command(std::env::current_exe().unwrap().with_extension("worker"))
    } else {
        background::command(env!("CARGO_BIN_EXE_streameast"))
    }
}

fn supervised_worker(option: &str, requested: u16) -> u16 {
    let mut worker = worker_command()
        .args([option, &requested.to_string(), "--parent-pipe"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(worker.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port = line
        .trim()
        .strip_prefix("PORT ")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    assert_ne!(port, 0);
    let response = client()
        .get(format!("http://127.0.0.1:{port}/manifest.json"))
        .send()
        .unwrap();
    assert_eq!(response.status(), 200);
    drop(worker.stdin.take());
    assert!(worker.wait().unwrap().success());
    port
}

#[test]
fn supervised_worker_reports_port_and_stops_on_pipe_close() {
    supervised_worker("--port", 0);
}

#[test]
fn supervised_worker_falls_back_only_for_a_busy_preferred_port() {
    let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = occupied.local_addr().unwrap().port();
    let strict = worker_command()
        .args(["--port", &port.to_string(), "--parent-pipe"])
        .output()
        .unwrap();
    assert!(!strict.status.success());
    assert!(
        String::from_utf8_lossy(&strict.stderr)
            .contains(&format!("Could not bind local Stremio port {port}"))
    );

    assert_ne!(supervised_worker("--prefer-port", port), port);
    drop(occupied);
    assert_eq!(supervised_worker("--prefer-port", port), port);
}
