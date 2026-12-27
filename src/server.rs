//! A loopback-only Stremio HTTP adapter. The catalog and media interfaces can be
//! replaced independently, including by in-memory sources in offline tests.

use crate::{
    buffer::{Http, Loader},
    catalog, diagnostics,
    engine::Engine,
    provider::{self, Broadcast},
    schedule::Event,
    upgrade::Playback,
};
use anyhow::{Context, Result, anyhow};
use bytes::Bytes;
use chrono::{DateTime, Local, Utc};
use html_escape::encode_text;
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, ErrorKind},
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
    sync::{
        Arc, Condvar, LazyLock, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tiny_http::{Header, Method, Request, Response};
use url::form_urlencoded;

pub trait Source: Send + Sync {
    fn discover(&self) -> Result<(Vec<String>, Vec<Event>)>;
    fn broadcasts(&self, mirrors: &[String], game: &Event) -> Result<Vec<Broadcast>>;
    fn progressive(
        &self,
        mirrors: &[String],
        game: &Event,
        _ready: &(dyn Fn(Broadcast) + Sync),
    ) -> Result<Vec<Broadcast>> {
        self.broadcasts(mirrors, game)
    }
}

struct Directory(String);

impl Source for Directory {
    fn discover(&self) -> Result<(Vec<String>, Vec<Event>)> {
        catalog::discover(&self.0)
    }

    fn broadcasts(&self, mirrors: &[String], game: &Event) -> Result<Vec<Broadcast>> {
        provider::broadcasts(mirrors, game)
    }

    fn progressive(
        &self,
        mirrors: &[String],
        game: &Event,
        ready: &(dyn Fn(Broadcast) + Sync),
    ) -> Result<Vec<Broadcast>> {
        provider::broadcasts_progressive(mirrors, game, ready)
    }
}

fn manifest() -> Value {
    json!({
        "id": "local.streameast.sports",
        "name": "StreamEast",
        "description": "Live sports and upcoming events from StreamEast's public schedule.",
        "version": env!("CARGO_PKG_VERSION"),
        "types": ["tv"],
        "resources": ["catalog","meta","stream"],
        "idPrefixes": ["streameast:"],
        "catalogs": [{"type":"tv", "id":"sports", "name":"StreamEast", "extra":[{"name":"search"}]}],
    })
}

pub fn event_id(event: &Event) -> String {
    format!(
        "streameast:{}",
        event.path.trim_matches('/').replace('/', ":")
    )
}

fn scheduled_start(event: &Event) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(event.start?, 0)
}

fn status(event: &Event, now: i64) -> String {
    if event.live {
        return "LIVE".into();
    }
    let Some(start) = scheduled_start(event) else {
        return "Upcoming".into();
    };
    if start.timestamp() <= now {
        return "Starting soon".into();
    }
    // Round up so the final minute never appears as zero before kickoff.
    let minutes = start.timestamp().abs_diff(now).div_ceil(60);
    format!("in {:02}h {:02}m", minutes / 60, minutes % 60)
}

#[test]
fn countdown_keeps_total_hours_and_waits_for_live_confirmation() {
    let mut game = Event::new("/nfl/game/", "Bills vs Packers", "NFL", false);
    game.start = Some(0);
    for (seconds, expected) in [
        (26 * 3600 + 10 * 60, "in 26h 10m"),
        (3600, "in 01h 00m"),
        (61, "in 00h 02m"),
        (1, "in 00h 01m"),
        (0, "Starting soon"),
        (-1, "Starting soon"),
    ] {
        assert_eq!(status(&game, -seconds), expected);
    }
    game.live = true;
    assert_eq!(status(&game, -60), "LIVE");
}

#[test]
fn scheduled_card_shows_countdown_and_local_start_in_details() {
    use chrono::TimeZone;

    let mut game = Event::new("/nfl/game/", "Bills vs Packers", "NFL", false);
    game.start = Some(
        Local
            .with_ymd_and_hms(2026, 12, 14, 9, 0, 0)
            .unwrap()
            .timestamp(),
    );
    let now = game.start.unwrap() - 150 * 60;
    let card = meta(&game, "http://localhost", now);
    assert_eq!(card["name"], "NFL · in 02h 30m · Bills vs Packers");
    assert!(poster(&game, now).contains("in 02h 30m"));
    assert_eq!(card["description"], "NFL · Mon 09:00 · Bills vs Packers");
}

fn meta(game: &Event, base: &str, now: i64) -> Value {
    let id = event_id(game);
    let state = status(game, now);
    let title = format!("{} · {state} · {}", game.sport, game.name);
    let description = match scheduled_start(game) {
        Some(start) if !game.live => {
            let local = start.with_timezone(&Local).format("%a %H:%M");
            format!("{} · {local} · {}", game.sport, game.name)
        }
        _ => title.clone(),
    };
    // Phone cards carry the artwork in the catalog. A rendering failure must
    // not hide a game or block clients that load artwork separately.
    #[cfg(target_os = "android")]
    let phone_card =
        crate::android::phone_card(&game.sport, &state, &game.name).unwrap_or_default();
    #[cfg(not(target_os = "android"))]
    let phone_card = None;
    let (shape, image) = match phone_card {
        Some(image) => ("square", image),
        None => (
            "landscape",
            format!("{base}/poster/{id}.{}", poster_format()),
        ),
    };
    json!({
        "id": id, "type":"tv", "name":title,
        "genres":[game.sport], "posterShape":shape, "poster":image,
        "description":description,
        "behaviorHints":{"isLive":true},
    })
}

fn poster_format() -> &'static str {
    // Android device tests run the Rust server without an attached JVM.
    #[cfg(target_os = "android")]
    if crate::android::has_player() {
        return "png";
    }
    "svg"
}

#[test]
fn long_poster_title_keeps_a_legible_escaped_prefix() {
    let game = Event::new(
        "/nba/game/",
        &format!("A & {}", "é".repeat(521)),
        "NBA",
        true,
    );
    let poster = poster(&game, 0);
    assert!(poster.contains(r#"font-size="20">A &amp; é"#));
    assert!(poster.contains("…</text>"));
}

fn poster(event: &Event, now: i64) -> String {
    static SEPARATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i) - | vs\.? ").unwrap());
    let title: String = SEPARATOR
        .splitn(&event.name, 2)
        .enumerate()
        .filter(|(_, part)| !part.is_empty())
        .map(|(i, part)| {
            // Keep long labels at least as readable as the status line.
            const STATUS_SIZE: usize = 20;
            const WIDTH: usize = 520;
            let count = part.chars().count();
            let text = if count > WIDTH / STATUS_SIZE {
                format!(
                    "{}…",
                    part.chars()
                        .take(WIDTH / STATUS_SIZE - 1)
                        .collect::<String>()
                )
            } else {
                part.to_owned()
            };
            format!(
                r#"<text x="24" y="{}" font-size="{}">{}</text>"#,
                158 + i * 43,
                (WIDTH / count).clamp(STATUS_SIZE, 32),
                encode_text(&text)
            )
        })
        .collect();
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="480" height="270">
    <rect width="480" height="270" fill="#101b32"/>
    <circle cx="429" cy="221" r="131" fill="none" stroke="#1a2e4f" stroke-width="48"/>
    <g font-family="Arial,sans-serif" font-weight="bold" fill="#ffffff">
    <text x="24" y="51" font-size="25" fill="#61ebc5">{}</text>
    <text x="24" y="86" font-size="20">{}</text>{title}</g></svg>"##,
        encode_text(&event.sport),
        encode_text(&status(event, now))
    )
}

struct Channel {
    key: String,
    generation: u64,
    // Only HTTP consumers hold a Channel. Discovery must not keep an otherwise
    // unused channel alive after publishing its result.
    lookup: Arc<Lookup>,
}

#[derive(Default)]
struct Lookup {
    state: Mutex<Discovery>,
    changed: Condvar,
}

#[derive(Default)]
struct Discovery {
    pending: Option<String>,
    engine: Option<Arc<Playback>>,
    requested: bool,
    complete: bool,
    failed: bool,
    first: Option<f64>,
    total: Option<f64>,
}

impl Channel {
    fn stream(&self, app: &Arc<App>, game: &Event) -> Result<Value> {
        // The local URL already exists. Only upcoming events need a confirmed
        // link before offering a selection.
        let mut state = self.lookup.state.lock().unwrap();
        if !game.live {
            // A concurrent schedule update may have changed a deferred live
            // event to upcoming. Never wait on a lookup that has not started.
            if !state.complete {
                self.lookup.start(app, &mut state)?;
            }
            state = self
                .lookup
                .changed
                .wait_while(state, |s| !s.complete)
                .unwrap();
            anyhow::ensure!(!state.failed, "Source lookup failed");
        }
        if state.complete && state.engine.is_none() && state.pending.is_none() {
            return Ok(json!([]));
        }
        Ok(json!([{
            "name": if game.live { "Watch Live" } else { "StreamEast" },
            "description": game.name,
            "url": format!("{}/live/{}/index.m3u8", app.base, self.key),
            "behaviorHints": {"notWebReady": true}
        }]))
    }

    fn in_use(self: &Arc<Self>) -> bool {
        if Arc::strong_count(self) > 1 {
            return true;
        }
        let state = self.lookup.state.lock().unwrap();
        // Discovery owns only the lookup between advertising a live URL and
        // the first player request. Deferred lookups still have a pending ID.
        (!state.complete && state.pending.is_none())
            || state.engine.as_ref().is_some_and(|e| e.active())
    }

    fn engine(&self) -> Option<Arc<Playback>> {
        self.lookup.state.lock().unwrap().engine.clone()
    }

    // Keep the saved URL. A schedule refresh discards idle lookup results on
    // every platform. Expiry applies only to the player past its last deadline.
    fn release_idle(&mut self, id: &str, generation: u64, expired: Option<&Arc<Playback>>) {
        let mut state = self.lookup.state.lock().unwrap();
        if !state.complete || state.engine.as_ref().is_some_and(|e| e.active()) {
            return;
        }
        if let Some(expired) = expired
            && (!state.requested
                || state
                    .engine
                    .as_ref()
                    .is_none_or(|e| !Arc::ptr_eq(e, expired)))
        {
            return;
        }
        self.generation = generation;
        *state = Discovery {
            pending: Some(id.to_owned()),
            ..Discovery::default()
        };
    }

    fn reusable(self: &Arc<Self>, generation: u64, retry_empty: bool, lazy: bool) -> bool {
        let s = self.lookup.state.lock().unwrap();
        if s.pending.is_some() {
            // Reopening a desktop card starts discovery even after a worker expired.
            return (lazy && self.generation == generation) || Arc::strong_count(self) > 1;
        }
        if !s.complete {
            return true;
        }
        let current = self.generation == generation;
        // Repeated stream requests must not re-advertise a known empty result.
        // Reopening the card or refreshing the schedule can try again.
        if s.engine.is_none() {
            return current && !retry_empty;
        }
        let prepared = current && !s.requested;
        drop(s);
        prepared || self.in_use()
    }
}

impl Lookup {
    fn start(self: &Arc<Self>, app: &Arc<App>, s: &mut Discovery) -> Result<()> {
        if let Some(id) = s.pending.take() {
            *s = Discovery::default();
            let work = self.clone();
            let app = app.clone();
            if let Err(error) = thread::Builder::new()
                .name("game-discovery".into())
                .spawn(move || work.discover(&app, &id))
            {
                s.failed = true;
                s.complete = true;
                self.changed.notify_all();
                return Err(error.into());
            }
        }
        Ok(())
    }

    fn playlist(self: &Arc<Self>, app: &Arc<App>) -> Result<String> {
        let (engine, early) = {
            let mut s = self.state.lock().unwrap();
            self.start(app, &mut s)?;
            s.requested = true;
            // Only the player waits. The condition variable releases the lock
            // so discovery can publish its first result or signal failure.
            let s = self
                .changed
                .wait_while(s, |s| s.engine.is_none() && !s.complete)
                .unwrap();
            (
                s.engine.clone().context("No supported source")?,
                !s.complete,
            )
        };
        let result = engine.playlist();
        if early && result.is_err() {
            // Startup may have snapshotted only the first source. Retry with
            // the completed set if that source could not deliver video.
            let s = self
                .changed
                .wait_while(self.state.lock().unwrap(), |s| !s.complete)
                .unwrap();
            drop(s);
            return engine.playlist();
        }
        result
    }

    fn discover(&self, app: &App, id: &str) {
        // A saved playlist URL can outlive the schedule that advertised it.
        // Snapshot the event and mirrors together, then release the lock before I/O.
        let source = {
            let catalog = app.catalog.lock().unwrap();
            catalog
                .event(id)
                .filter(|game| !game.premium)
                .map(|game| (catalog.mirrors.clone(), game.clone()))
        };
        let began = Instant::now();
        let first = |source: Broadcast| {
            let mut s = self.state.lock().unwrap();
            if s.engine.is_none() {
                s.engine = Some(Playback::preview(
                    Engine::new(vec![source], app.loader.clone()),
                    app.installed.clone(),
                ));
                s.first = Some(began.elapsed().as_secs_f64());
                self.changed.notify_all();
            }
        };
        let result = match source {
            Some((mirrors, game)) if game.live => app.source.progressive(&mirrors, &game, &first),
            Some((mirrors, game)) => app.source.broadcasts(&mirrors, &game),
            None => Ok(Vec::new()),
        };
        let mut s = self.state.lock().unwrap();
        s.failed = result.is_err();
        let choices = result.unwrap_or_default();
        if !choices.is_empty() {
            s.first.get_or_insert_with(|| began.elapsed().as_secs_f64());
        }
        if app.lazy_live_sources && !s.requested && !choices.is_empty() {
            // An upcoming selection only needs proof of availability. Keep
            // that result and the saved URL, and reopen readers on playback.
            s.pending = Some(id.to_owned());
            s.engine = None;
        } else if !choices.is_empty() && (s.engine.is_none() || !s.requested) {
            // A player waiting before the first callback still needs an
            // engine if the provider only returns a final list.
            s.engine = Some(Playback::new(
                Engine::new(choices, app.loader.clone()),
                app.installed.clone(),
            ));
        } else if let Some(engine) = &s.engine {
            engine.finish_discovery(choices);
        }
        s.complete = true;
        s.total = Some(began.elapsed().as_secs_f64());
        self.changed.notify_all();
        // A preview can expire before the last mirror finishes, after the
        // expiry thread has already gone back to sleep.
        if s.requested
            && let Some(engine) = s.engine.clone()
        {
            drop(s);
            app.expire(id, &engine);
        }
    }
}

#[derive(Default)]
struct Catalog {
    generation: u64,
    requests: u64,
    mirrors: Vec<String>,
    games: Arc<[Event]>,
    channels: HashMap<String, Arc<Channel>>,
}

impl Catalog {
    fn event(&self, id: &str) -> Option<&Event> {
        self.games.iter().find(|g| event_id(g) == id)
    }
}

struct App {
    installed: Option<(PathBuf, String)>,
    source: Arc<dyn Source>,
    loader: Arc<dyn Loader>,
    catalog: Mutex<Catalog>,
    refresh_gate: Mutex<()>,
    background_catalog: bool,
    lazy_live_sources: bool,
    base: String,
    port: u16,
}

type Reply = Response<Cursor<Bytes>>;

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).expect("static HTTP header")
}

fn body(mime: &str, data: impl Into<Bytes>) -> Reply {
    let data = data.into();
    let length = data.len();
    Response::empty(200)
        .with_data(Cursor::new(data), Some(length))
        // Every body has a known size, including media larger than tiny_http's chunking threshold.
        .with_chunked_threshold(usize::MAX)
        .with_header(header("Content-Type", mime))
}

fn json(data: Value) -> Reply {
    body("application/json", data.to_string())
}

fn event_key(raw: &str) -> Option<String> {
    static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^streameast:[\w:-]+$").unwrap());
    if raw.contains(['=', '&']) {
        return None;
    }
    let (id, _) = form_urlencoded::parse(raw.as_bytes()).next()?;
    KEY.is_match(&id).then(|| id.into_owned())
}

impl App {
    fn refresh(&self, force: bool) -> Result<()> {
        let generation = self.catalog.lock().unwrap().generation;
        if !force && generation != 0 {
            return Ok(());
        }
        let leader = self.refresh_gate.lock().unwrap();
        if self.catalog.lock().unwrap().generation != generation {
            return Ok(());
        }
        self.load_catalog(leader)
    }

    // Only the refresh leader visits mirrors. Keep the last successful schedule
    // available while a slow mirror responds, and never poll an idle phone.
    fn refresh_in_background(self: &Arc<Self>) -> Result<()> {
        let app = self.clone();
        thread::Builder::new()
            .name("schedule".into())
            .spawn(move || {
                if let Ok(leader) = app.refresh_gate.try_lock() {
                    let _ = app.load_catalog(leader);
                }
            })?;
        Ok(())
    }

    fn load_catalog(&self, leader: MutexGuard<'_, ()>) -> Result<()> {
        let (mirrors, games) = self.source.discover()?;
        let ids: HashSet<_> = games.iter().map(event_id).collect();
        let games = Arc::from(games);
        let mut catalog = self.catalog.lock().unwrap();
        catalog.generation += 1;
        let generation = catalog.generation;
        catalog.channels.retain(|id, ch| {
            if !ids.contains(id) {
                return ch.in_use();
            }
            if let Some(ch) = Arc::get_mut(ch) {
                ch.release_idle(id, generation, None);
            }
            true
        });
        catalog.mirrors = mirrors;
        catalog.games = games;
        // Anyone who sees this generation can start the next refresh.
        drop(leader);
        Ok(())
    }

    fn engines(&self) -> Vec<(String, Arc<Playback>)> {
        self.catalog
            .lock()
            .unwrap()
            .channels
            .iter()
            .filter_map(|(id, c)| c.engine().map(|engine| (id.clone(), engine)))
            .collect()
    }

    fn expire(&self, id: &str, engine: &Arc<Playback>) -> Option<Duration> {
        let next = engine.expire();
        if next.is_none() {
            let mut catalog = self.catalog.lock().unwrap();
            let generation = catalog.generation;
            // A live HTTP request holds a channel reference until it finishes.
            if let Some(ch) = catalog.channels.get_mut(id).and_then(Arc::get_mut) {
                ch.release_idle(id, generation, Some(engine));
            }
        }
        next
    }

    fn prepare(self: &Arc<Self>, game: &Event, retry_empty: bool) -> Result<Arc<Channel>> {
        let id = event_id(game);
        let mut catalog = self.catalog.lock().unwrap();
        let previous = catalog.channels.get(&id);
        if let Some(channel) = previous
            && channel.reusable(catalog.generation, retry_empty, self.lazy_live_sources)
        {
            return Ok(channel.clone());
        }
        // Preserve a cached local URL when upstream URLs need to be rediscovered.
        let key = previous
            .map(|c| c.key.clone())
            .unwrap_or_else(|| format!("{:032x}", rand::random::<u128>()));
        let lookup = Arc::new(Lookup::default());
        {
            let mut s = lookup.state.lock().unwrap();
            s.pending = Some(id.clone());
            if !self.lazy_live_sources || !game.live {
                lookup.start(self, &mut s)?;
            }
        }
        let channel = Arc::new(Channel {
            key,
            generation: catalog.generation,
            lookup,
        });
        catalog.channels.insert(id, channel.clone());
        Ok(channel)
    }

    fn route(self: &Arc<Self>, path: &str, head: bool) -> Result<Option<Reply>> {
        static SPORTS: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^/catalog/tv/sports(?:/([^/]+))?\.json$").unwrap());
        static LIVE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^/live/([a-f0-9]+)/([a-f0-9]{64}\.ts|index\.m3u8)$").unwrap()
        });
        if path == "/manifest.json" {
            return Ok(Some(json(manifest())));
        }
        if path == "/diagnostics.json" {
            let sessions: Vec<_> = self
                .engines()
                .iter()
                .map(|(_, e)| e.status())
                .filter(|s| !s["activeSource"].is_null())
                .collect();
            let catalog = self.catalog.lock().unwrap();
            let lookups: Vec<_> = catalog.channels.values().map(|c| {
                let s = c.lookup.state.lock().unwrap();
                json!({"firstSourceSeconds":s.first,"allSourcesSeconds":s.total,"complete":s.complete,
                    "waitingForSource":s.requested && s.engine.is_none() && !s.complete})
            }).collect();
            return Ok(Some(json(
                json!({"version":env!("CARGO_PKG_VERSION"),"workerPort":self.port,
                "catalogRequests":catalog.requests,"games":catalog.games.len(),
                "issues":diagnostics::snapshot(),"playback":sessions,"lookups":lookups}),
            )));
        }
        if let Some(m) = LIVE.captures(path) {
            let current = self
                .catalog
                .lock()
                .unwrap()
                .channels
                .values()
                .find(|c| c.key == m[1])
                .cloned();
            let Some(channel) = current else {
                return Ok(None);
            };
            let reply = match &m[2] {
                "index.m3u8" => body(
                    "application/vnd.apple.mpegurl",
                    channel.lookup.playlist(self)?,
                ),
                name => {
                    let engine = channel.engine().context("Missing source")?;
                    let data = if head {
                        engine.segment_head(name)?
                    } else {
                        engine.segment(name)?
                    };
                    body("video/mp2t", data)
                }
            };
            return Ok(Some(reply));
        }
        if let Some(m) = SPORTS.captures(path) {
            let warm = {
                let mut catalog = self.catalog.lock().unwrap();
                catalog.requests += 1;
                catalog.generation != 0
            };
            if self.background_catalog && warm {
                self.refresh_in_background()?;
            } else {
                self.refresh(!self.background_catalog)?;
            }
            let extra = m.get(1).map_or("", |value| value.as_str());
            let query = form_urlencoded::parse(extra.as_bytes())
                .find_map(|(key, value)| (key == "search").then(|| value.to_lowercase()))
                .unwrap_or_default();
            let games = self.catalog.lock().unwrap().games.clone();
            let now = Utc::now().timestamp();
            let metas: Vec<_> = games
                .iter()
                .filter(|g| {
                    query.is_empty()
                        || format!("{} {}", g.sport, g.name)
                            .to_lowercase()
                            .contains(&query)
                })
                .map(|game| meta(game, &self.base, now))
                .collect();
            return Ok(Some(json(json!({"metas":metas}))));
        }
        let (kind, raw) = if let Some(id) = path
            .strip_prefix("/poster/")
            .and_then(|p| p.strip_suffix(".svg"))
        {
            ("poster", id)
        } else if let Some(id) = path
            .strip_prefix("/poster/")
            .and_then(|p| p.strip_suffix(".png"))
            && poster_format() == "png"
        {
            ("png", id)
        } else if let Some((prefix, id)) =
            path.strip_suffix(".json").and_then(|p| p.rsplit_once('/'))
            && matches!(prefix, "/meta/tv" | "/stream/tv")
        {
            (prefix, id)
        } else {
            return Ok(None);
        };
        let Some(id) = event_key(raw) else {
            return Ok(None);
        };
        self.refresh(false)?;
        let event = self.catalog.lock().unwrap().event(&id).cloned();
        match kind {
            "poster" => {
                Ok(event.map(|game| body("image/svg+xml", poster(&game, Utc::now().timestamp()))))
            }
            #[cfg(target_os = "android")]
            "png" => event
                .map(|game| {
                    let image = crate::android::poster(
                        &game.sport,
                        &status(&game, Utc::now().timestamp()),
                        &game.name,
                    )?;
                    Ok(body("image/png", image))
                })
                .transpose(),
            "/meta/tv" => {
                if let Some(game) = &event
                    && game.live
                    && !game.premium
                {
                    let _ = self.prepare(game, true);
                }
                Ok(Some(json(
                    json!({"meta":event.map(|g|meta(&g,&self.base,Utc::now().timestamp()))}),
                )))
            }
            _ => {
                let streams = match event {
                    Some(game) if !game.premium => {
                        self.prepare(&game, !game.live)?.stream(self, &game)?
                    }
                    _ => json!([]),
                };
                Ok(Some(json(json!({"streams":streams}))))
            }
        }
    }

    fn handle(self: &Arc<Self>, request: Request, wake: &mpsc::SyncSender<()>) {
        let path = request.url().split('?').next().unwrap_or_default();
        let mut response = match request.method() {
            Method::Get | Method::Head => match self.route(path, request.method() == &Method::Head)
            {
                Ok(Some(response)) => response,
                Ok(None) => json(json!({"error":"Not found"})).with_status_code(404),
                Err(_) => json(json!({"error":"Source unavailable"})).with_status_code(502),
            },
            Method::Options => Response::empty(204)
                .with_data(Cursor::new(Bytes::new()), Some(0))
                .with_header(header("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS"))
                .with_header(header("Access-Control-Allow-Headers", "*")),
            _ => json(json!({"error":"Method not allowed"})).with_status_code(405),
        };
        // A concurrent card or stream lookup can hold the last extra Channel
        // reference when expiry runs. Retry after that reference is released.
        if path.starts_with("/live/")
            || path.starts_with("/meta/tv/")
            || path.starts_with("/stream/tv/")
        {
            let _ = wake.try_send(());
        }
        response.add_header(header("Cache-Control", "no-store"));
        if path != "/diagnostics.json" {
            response.add_header(header("Access-Control-Allow-Origin", "*"));
        }
        // A dropped player connection is expected during seeks and shutdown.
        let _ = request.respond(response);
    }
}

// Stremio stores the port in the add-on URL. These stay below the ranges that
// Android, Linux and macOS assign to outgoing connections, so an unrelated app
// is unlikely to hold the same one at the next start.
const FALLBACK_PORTS: std::ops::Range<u16> = 17000..17010;
// tiny_http closes its listener on another thread after a stop.
const RELEASE_WAIT: Duration = Duration::from_secs(2);

fn bind(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
}

/// Keep the preferred port if it frees up shortly. Otherwise try the same
/// alternatives in the same order every time, then any free port.
fn bind_preferred(
    port: u16,
    alternatives: impl IntoIterator<Item = u16>,
    wait: Duration,
) -> Result<TcpListener> {
    let started = Instant::now();
    loop {
        match bind(port) {
            Err(e) if e.kind() == ErrorKind::AddrInUse => {
                if started.elapsed() >= wait {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
            result => {
                return result.with_context(|| format!("Could not bind local Stremio port {port}"));
            }
        }
    }
    alternatives
        .into_iter()
        .find_map(|other| bind(other).ok())
        .map_or_else(|| bind(0), Ok)
        .with_context(|| format!("Local port {port} is busy and no alternative could be bound"))
}

#[test]
fn a_busy_port_uses_the_same_alternative_and_a_released_port_is_kept() {
    let port = |socket: &TcpListener| socket.local_addr().unwrap().port();
    let held = bind(0).unwrap();
    let spare = bind(0).unwrap();
    let (busy, taken) = (port(&held), port(&spare));
    let free = port(&bind(0).unwrap());
    for _ in 0..2 {
        let socket = bind_preferred(busy, [taken, free], Duration::ZERO).unwrap();
        assert_eq!(port(&socket), free);
    }
    let socket = bind_preferred(busy, [taken], Duration::ZERO).unwrap();
    assert!(![busy, taken].contains(&port(&socket)));
    let release = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        drop(held);
    });
    let socket = bind_preferred(busy, [free], RELEASE_WAIT).unwrap();
    assert_eq!(port(&socket), busy);
    release.join().unwrap();
}

#[derive(Clone)]
pub struct Server {
    listener: Arc<tiny_http::Server>,
    closed: Arc<AtomicBool>,
    app: Arc<App>,
}

impl Server {
    pub fn bind(port: u16, preferred: String) -> Result<Self> {
        Self::bind_worker(port, false, preferred)
    }

    pub fn bind_worker(port: u16, allow_fallback: bool, mirror: String) -> Result<Self> {
        Self::listen(
            port,
            allow_fallback,
            Arc::new(Directory(mirror)),
            Arc::new(Http::new()?),
        )
    }

    pub fn with_source(
        port: u16,
        source: Arc<dyn Source>,
        loader: Arc<dyn Loader>,
    ) -> Result<Self> {
        Self::listen(port, false, source, loader)
    }

    fn listen(
        port: u16,
        allow_fallback: bool,
        source: Arc<dyn Source>,
        loader: Arc<dyn Loader>,
    ) -> Result<Self> {
        let socket = if allow_fallback && port != 0 {
            bind_preferred(port, FALLBACK_PORTS, RELEASE_WAIT)?
        } else {
            bind(port).with_context(|| format!("Could not bind local Stremio port {port}"))?
        };
        let port = socket.local_addr()?.port();
        let listener = tiny_http::Server::from_listener(socket, None)
            .map_err(|e| anyhow!("Could not start local Stremio server on port {port}: {e}"))?;
        let app = App {
            installed: None,
            source,
            loader,
            port,
            base: format!("http://127.0.0.1:{port}"),
            catalog: Mutex::default(),
            refresh_gate: Mutex::default(),
            background_catalog: false,
            lazy_live_sources: false,
        };
        Ok(Self {
            listener: Arc::new(listener),
            closed: Arc::new(AtomicBool::new(false)),
            app: Arc::new(app),
        })
    }

    pub fn with_background_catalog(mut self) -> Self {
        Arc::get_mut(&mut self.app)
            .expect("configure before sharing")
            .background_catalog = true;
        self
    }

    // Android readers retain a WebView. Browsing a live card only needs the
    // local URL, so wait until a player actually asks for its playlist.
    pub fn with_lazy_live_sources(mut self) -> Self {
        Arc::get_mut(&mut self.app)
            .expect("configure before sharing")
            .lazy_live_sources = true;
        self
    }

    pub fn with_updates(mut self, root: PathBuf, release: String) -> Self {
        Arc::get_mut(&mut self.app)
            .expect("configure before sharing")
            .installed = Some((root, release));
        self
    }

    pub fn port(&self) -> u16 {
        self.app.port
    }

    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        self.listener.unblock();
    }

    pub fn serve(&self) -> Result<()> {
        if self.app.background_catalog {
            self.app.refresh_in_background()?;
        }
        // Coalesce wakeups. Expiry follows media deadlines and does not poll while idle.
        let (wake, activity) = mpsc::sync_channel(1);
        let app = self.app.clone();
        thread::Builder::new()
            .name("media-expiry".into())
            .spawn(move || {
                loop {
                    let next = app
                        .engines()
                        .iter()
                        .filter_map(|(id, engine)| app.expire(id, engine))
                        .min();
                    match next {
                        Some(delay) => {
                            if let Err(mpsc::RecvTimeoutError::Disconnected) =
                                activity.recv_timeout(delay)
                            {
                                break;
                            }
                        }
                        None => {
                            if activity.recv().is_err() {
                                break;
                            }
                        }
                    }
                }
            })?;
        while !self.closed.load(Ordering::Acquire) {
            let request = match self.listener.recv() {
                Ok(request) => request,
                Err(_) if self.closed.load(Ordering::Acquire) => break,
                Err(e) => return Err(e.into()),
            };
            let app = self.app.clone();
            let notify = wake.clone();
            thread::Builder::new()
                .name("addon-http".into())
                .spawn(move || app.handle(request, &notify))?;
        }
        Ok(())
    }
}
