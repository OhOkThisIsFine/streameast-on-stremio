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
use chrono::{DateTime, Local};
use html_escape::encode_text;
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Cursor,
    net::Ipv4Addr,
    path::PathBuf,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};
use tiny_http::{Header, Method, Request, Response};
use url::form_urlencoded;

pub trait Source: Send + Sync {
    fn discover(&self) -> Result<(Vec<String>, Vec<Event>)>;
    fn broadcasts(&self, mirrors: &[String], game: &Event) -> Result<Vec<Broadcast>>;
}

struct Directory(String);

impl Source for Directory {
    fn discover(&self) -> Result<(Vec<String>, Vec<Event>)> {
        catalog::discover(&self.0)
    }

    fn broadcasts(&self, mirrors: &[String], game: &Event) -> Result<Vec<Broadcast>> {
        provider::broadcasts(mirrors, game)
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

fn status(event: &Event) -> String {
    if event.live {
        "LIVE".into()
    } else if let Some(stamp) = event.start.and_then(|t| DateTime::from_timestamp(t, 0)) {
        stamp
            .with_timezone(&Local)
            .format("%a %H:%M %Z")
            .to_string()
    } else {
        "Upcoming".into()
    }
}

fn meta(game: &Event, base: &str) -> Value {
    let id = event_id(game);
    let state = status(game);
    json!({
        "id": id, "type":"tv", "name":format!("{state} · {}",game.name),
        "genres":[game.sport], "posterShape":"landscape",
        "poster":format!("{base}/poster/{id}.svg"),
        "description":format!("{} · {state} · {}",game.sport,game.name),
        "behaviorHints":{"isLive":true},
    })
}

fn poster(event: &Event) -> String {
    static SEPARATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i) - | vs\.? ").unwrap());
    let title: String = SEPARATOR
        .splitn(&event.name, 2)
        .enumerate()
        .filter(|(_, part)| !part.is_empty())
        .map(|(i, part)| {
            format!(
                r#"<text x="24" y="{}" font-size="{}">{}</text>"#,
                158 + i * 43,
                32.min(520 / part.chars().count()),
                encode_text(part)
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
        encode_text(&status(event))
    )
}

struct Channel {
    key: String,
    engine: Arc<Playback>,
}

impl Channel {
    fn stream(&self, base: &str, game: &Event) -> Value {
        json!([{
            "name": if game.live { "Watch Live" } else { "StreamEast" },
            "description": game.name,
            "url": format!("{base}/live/{}/index.m3u8", self.key),
            "behaviorHints": {"notWebReady": true}
        }])
    }

    fn in_use(self: &Arc<Self>) -> bool {
        // A player can be inside the first playlist request before delivery starts.
        Arc::strong_count(self) > 1 || self.engine.active()
    }
}

#[derive(Default)]
struct Catalog {
    mirrors: Vec<String>,
    games: Vec<Event>,
    channels: HashMap<String, Arc<Channel>>,
}

struct App {
    installed: Option<(PathBuf, String)>,
    source: Arc<dyn Source>,
    loader: Arc<dyn Loader>,
    catalog: Mutex<Catalog>,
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
    fn refresh(&self) -> Result<()> {
        let (mirrors, games) = self.source.discover()?;
        let ids: HashSet<_> = games.iter().map(event_id).collect();
        let mut catalog = self.catalog.lock().unwrap();
        catalog
            .channels
            .retain(|id, ch| ids.contains(id) || ch.in_use());
        catalog.mirrors = mirrors;
        catalog.games = games;
        Ok(())
    }

    fn engines(&self) -> Vec<Arc<Playback>> {
        self.catalog
            .lock()
            .unwrap()
            .channels
            .values()
            .map(|c| c.engine.clone())
            .collect()
    }

    fn streams(&self, game: &Event) -> Result<Value> {
        let id = event_id(game);
        let (mirrors, old) = {
            let catalog = self.catalog.lock().unwrap();
            let previous = catalog.channels.get(&id);
            if let Some(channel) = previous
                && channel.in_use()
            {
                return Ok(channel.stream(&self.base, game));
            }
            (catalog.mirrors.clone(), previous.map(Arc::downgrade))
        };
        let choices = self.source.broadcasts(&mirrors, game)?;
        let mut catalog = self.catalog.lock().unwrap();
        let previous = catalog.channels.get(&id);
        if let Some(channel) = previous
            && (channel.in_use()
                || old
                    .as_ref()
                    .is_none_or(|saved| !saved.ptr_eq(&Arc::downgrade(channel))))
        {
            return Ok(channel.stream(&self.base, game));
        }
        if choices.is_empty() {
            return Ok(json!([]));
        }
        // Preserve a cached local URL when upstream URLs need to be rediscovered.
        let key = previous
            .map(|c| c.key.clone())
            .unwrap_or_else(|| format!("{:032x}", rand::random::<u128>()));
        let channel = Arc::new(Channel {
            key,
            engine: Playback::new(
                Engine::new(choices, self.loader.clone()),
                self.installed.clone(),
            ),
        });
        let streams = channel.stream(&self.base, game);
        catalog.channels.insert(id, channel);
        Ok(streams)
    }

    fn route(&self, path: &str) -> Result<Option<Reply>> {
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
                .map(|e| e.status())
                .filter(|s| !s["activeSource"].is_null())
                .collect();
            return Ok(Some(json(
                json!({"version":env!("CARGO_PKG_VERSION"),"workerPort":self.port,
                "issues":diagnostics::snapshot(),"playback":sessions}),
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
                "index.m3u8" => body("application/vnd.apple.mpegurl", channel.engine.playlist()?),
                name => body("video/mp2t", channel.engine.segment(name)?),
            };
            return Ok(Some(reply));
        }
        if let Some(m) = SPORTS.captures(path) {
            self.refresh()?;
            let extra = m.get(1).map_or("", |value| value.as_str());
            let query = form_urlencoded::parse(extra.as_bytes())
                .find_map(|(key, value)| (key == "search").then(|| value.to_lowercase()))
                .unwrap_or_default();
            let games = self.catalog.lock().unwrap().games.clone();
            let metas: Vec<_> = games
                .iter()
                .filter(|g| {
                    format!("{} {}", g.sport, g.name)
                        .to_lowercase()
                        .contains(&query)
                })
                .map(|game| meta(game, &self.base))
                .collect();
            return Ok(Some(json(json!({"metas":metas}))));
        }
        let (kind, raw) = if let Some(id) = path
            .strip_prefix("/poster/")
            .and_then(|p| p.strip_suffix(".svg"))
        {
            ("poster", id)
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
        if self.catalog.lock().unwrap().games.is_empty() {
            self.refresh()?;
        }
        let event = self
            .catalog
            .lock()
            .unwrap()
            .games
            .iter()
            .find(|g| event_id(g) == id)
            .cloned();
        match kind {
            "poster" => Ok(event.map(|game| body("image/svg+xml", poster(&game)))),
            "/meta/tv" => Ok(Some(json(
                json!({"meta":event.map(|g|meta(&g,&self.base))}),
            ))),
            _ => {
                let streams = match event {
                    Some(game) => self.streams(&game)?,
                    None => json!([]),
                };
                Ok(Some(json(json!({"streams":streams}))))
            }
        }
    }

    fn handle(&self, request: Request, wake: &mpsc::SyncSender<()>) {
        let path = request.url().split('?').next().unwrap_or_default();
        let mut response = match request.method() {
            Method::Get | Method::Head => match self.route(path) {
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
        if path.starts_with("/live/") {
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

#[derive(Clone)]
pub struct Server {
    listener: Arc<tiny_http::Server>,
    closed: Arc<AtomicBool>,
    app: Arc<App>,
}

impl Server {
    pub fn bind(port: u16, preferred: String) -> Result<Self> {
        Self::with_source(port, Arc::new(Directory(preferred)), Arc::new(Http::new()?))
    }

    pub fn with_source(
        port: u16,
        source: Arc<dyn Source>,
        loader: Arc<dyn Loader>,
    ) -> Result<Self> {
        let listener = tiny_http::Server::http((Ipv4Addr::LOCALHOST, port))
            .map_err(|e| anyhow!("Could not bind local Stremio port {port}: {e}"))?;
        let port = listener
            .server_addr()
            .to_ip()
            .context("Expected local TCP listener")?
            .port();
        let app = App {
            installed: None,
            source,
            loader,
            port,
            base: format!("http://127.0.0.1:{port}"),
            catalog: Mutex::default(),
        };
        Ok(Self {
            listener: Arc::new(listener),
            closed: Arc::new(AtomicBool::new(false)),
            app: Arc::new(app),
        })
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
                        .filter_map(|engine| engine.expire())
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
