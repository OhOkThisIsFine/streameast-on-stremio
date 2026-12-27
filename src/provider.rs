//! Resolve only advertised free broadcasts. Keep matching mirrors in reserve.

use std::sync::Arc;

/// A player may supply a playlist loader alongside its URL. Its lifetime
/// follows the feed, including any in-flight refresh or mirror selection.
pub(crate) trait PlaylistReader: Send + Sync {
    fn read(&self, url: &str, master: bool) -> anyhow::Result<Vec<u8>>;
}

#[derive(Clone, Default)]
#[cfg_attr(
    feature = "desktop",
    derive(serde::Serialize, serde::Deserialize),
    serde(transparent)
)]
pub struct PlaylistUrl {
    pub(crate) address: String,
    #[cfg_attr(feature = "desktop", serde(skip))]
    pub(crate) reader: Option<Arc<dyn PlaylistReader>>,
    // The early player may be a backup in the directory-ordered result.
    #[cfg(feature = "desktop")]
    #[serde(skip)]
    pub(crate) preview: Option<Arc<Backup>>,
}

impl From<String> for PlaylistUrl {
    fn from(address: String) -> Self {
        Self {
            address,
            ..Self::default()
        }
    }
}

impl From<&str> for PlaylistUrl {
    fn from(address: &str) -> Self {
        address.to_owned().into()
    }
}

impl std::fmt::Debug for PlaylistUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PlaylistUrl(..)")
    }
}

impl PartialEq for PlaylistUrl {
    fn eq(&self, other: &Self) -> bool {
        self.address == other.address
    }
}
impl Eq for PlaylistUrl {}

#[cfg(test)]
impl PartialEq<&str> for PlaylistUrl {
    fn eq(&self, other: &&str) -> bool {
        self.address == *other
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "desktop", derive(serde::Serialize, serde::Deserialize))]
pub struct Backup {
    pub origin: String,
    pub path: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Broadcast {
    pub name: String,
    pub url: PlaylistUrl,
    pub backups: Vec<Backup>,
}

#[cfg(feature = "desktop")]
pub use desktop::{broadcasts, broadcasts_progressive, resolve};

#[cfg(feature = "desktop")]
mod desktop {
    use super::{Backup, Broadcast, PlaylistUrl};
    #[cfg(target_os = "android")]
    use crate::android::run_player;
    use crate::catalog::Visit;
    use crate::diagnostics;
    use crate::schedule::{Event, class, is_mirror, label};
    use anyhow::{Result, ensure};
    use rayon::prelude::*;
    use regex::Regex;
    use scraper::{Html, Selector};
    use serde_json::Value;
    use sha2::{Digest, Sha256};
    use std::collections::{HashMap, HashSet};
    #[cfg(not(target_os = "android"))]
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, LazyLock, Mutex, Once, OnceLock};
    use url::Url;

    // Look beside this worker so a running game keeps its runtime across updates.
    #[cfg(not(target_os = "android"))]
    fn node_executable(worker: &Path) -> PathBuf {
        let bundled = worker.with_file_name(if cfg!(windows) { "node.exe" } else { "node" });
        if bundled.is_file() {
            bundled
        } else {
            "node".into()
        }
    }

    #[cfg(not(target_os = "android"))]
    fn run_player(library: &str, config: &Value, origin: &str) -> Result<Option<PlaylistUrl>> {
        use crate::catalog::{AGENT, SOCKET_TIMEOUT};
        use serde_json::json;
        use std::io::Write;
        use std::process::{Command, Stdio};

        let mut command = Command::new(node_executable(&std::env::current_exe()?));
        command
            .args([
                "--permission",
                "--allow-net",
                "--disallow-code-generation-from-strings",
                "--input-type=commonjs",
                "--eval",
                include_str!("native.cjs"),
            ])
            .env_clear();
        for key in ["SystemRoot", "PATH"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let message = json!({
            "library": library, "config": config, "origin": origin,
            "userAgent": AGENT, "timeoutMs": SOCKET_TIMEOUT.as_millis(),
        });
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let sent = child
            .stdin
            .take()
            .unwrap()
            .write_all(message.to_string().as_bytes());
        let output = child.wait_with_output()?;
        sent?;
        ensure!(output.status.success(), "Player version or Node error");
        let data: Value = serde_json::from_slice(&output.stdout)?;
        Ok(data["url"].as_str().map(Into::into))
    }

    fn report_player(origin: &str, html: &str) {
        static HIDDEN: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)display\s*:\s*none|live chat").unwrap());
        let document = Html::parse_document(html);
        for frame in document.select(&Selector::parse("iframe[src]").unwrap()) {
            if frame.attr("hidden").is_some()
                || frame.value().attrs().any(|(_, v)| HIDDEN.is_match(v))
            {
                continue;
            }
            let Ok(url) = Url::parse(origin).and_then(|base| base.join(frame.attr("src").unwrap()))
            else {
                continue;
            };
            if url.host_str() == Some("auth.streamea.st") {
                continue;
            }
            let reason = if url
                .path()
                .to_ascii_lowercase()
                .ends_with("/clearkeyembed.php")
            {
                "Unsupported protected player"
            } else {
                "Unsupported embedded player"
            };
            diagnostics::report(reason, url.as_str());
            return;
        }
        diagnostics::report("Unsupported player", origin);
    }

    fn player_config(origin: &str, page: &str) -> Option<(String, Value)> {
        static BOOT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"var\s+_seEsBoot\s*=\s*(\{.*?\})\s*;").unwrap());
        static SCRIPT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#"src="(/js/se-es-main\.js(?:\?[^"]*)?)""#).unwrap());
        let (Some(boot), Some(script)) = (BOOT.captures(page), SCRIPT.captures(page)) else {
            report_player(origin, page);
            return None;
        };
        let config: Value = serde_json::from_str(&boot[1]).ok()?;
        let endpoint = config["hs"].as_str();
        if endpoint != Some("https://hs.embedse.com/v/hs") {
            diagnostics::report("Unsupported player host", endpoint.unwrap_or(origin));
            return None;
        }
        Some((
            format!("{origin}{}", html_escape::decode_html_entities(&script[1])),
            config,
        ))
    }

    // Share both success and failure across choices. A new discovery retries the URL.
    type Library = Arc<OnceLock<Option<Arc<String>>>>;
    #[derive(Default)]
    struct Player {
        scripts: Mutex<HashMap<String, Library>>,
    }

    impl Player {
        // Both runtimes execute only the reviewed native-HLS callback.
        fn checked_library(library: String) -> Result<Arc<String>> {
            ensure!(
                format!("{:x}", Sha256::digest(library.as_bytes()))
                    == "1c52ab3fe939bfd0b61ff688acdc61904301b31647dee2bd376880e3316702bb",
                "StreamEast player changed"
            );
            Ok(Arc::new(library))
        }

        fn script(
            &self,
            url: &str,
            load: impl FnOnce(&str) -> Result<String>,
        ) -> Option<Arc<String>> {
            let slot = self
                .scripts
                .lock()
                .unwrap()
                .entry(url.to_owned())
                .or_default()
                .clone();
            slot.get_or_init(|| {
                load(url)
                    .and_then(Self::checked_library)
                    .inspect_err(|_| diagnostics::report("Player download or version error", url))
                    .ok()
            })
            .clone()
        }

        fn configuration(
            option: &Backup,
            first: Option<&str>,
            load: impl FnOnce(&str) -> Option<(String, String)>,
        ) -> Option<(String, Value)> {
            if !is_mirror(&option.origin) || !option.path.starts_with('/') {
                return None;
            }
            if let Some(html) = first {
                // An inline-only choice already points to this page. Only a
                // separately advertised free choice can have another URL.
                if option.path.ends_with('/') {
                    return player_config(&option.origin, html);
                }
                if html.contains("_seEsBoot")
                    && let Some(config) = player_config(&option.origin, html)
                {
                    return Some(config);
                }
            }
            let (host, html) = load(&format!("{}{}", option.origin, option.path))?;
            if host != option.origin {
                return None;
            }
            player_config(&host, &html)
        }

        fn resolve(&self, option: &Backup, first: Option<&str>) -> Option<PlaylistUrl> {
            let (script, config) =
                Self::configuration(option, first, |url| Visit::new(&[]).ok()?.page(url).ok())?;
            let library = self.script(&script, |url| Ok(Visit::new(&[])?.page(url)?.1))?;
            let url = match run_player(&library, &config, &option.origin) {
                Ok(url) => url?,
                Err(_) => {
                    diagnostics::report("Player runtime error", &option.origin);
                    return None;
                }
            };
            if url.address.starts_with("https://hs.embedse.com/") {
                Some(url)
            } else {
                if !url.address.is_empty() {
                    diagnostics::report("Unsupported playlist host", &url.address);
                }
                None
            }
        }
    }

    pub fn resolve(option: &Backup) -> Option<PlaylistUrl> {
        Player::default().resolve(option, None)
    }

    impl Backup {
        // A game page without a menu is the primary choice for matching
        // mirrors, but its real address must survive deferred resolution.
        fn number(&self) -> &str {
            self.path
                .rsplit('/')
                .next()
                .filter(|n| !n.is_empty())
                .unwrap_or("1")
        }
    }

    fn choices(game: &Event, html: &str) -> Vec<(String, String)> {
        let document = Html::parse_document(html);
        let menu = Selector::parse(r#"a[class*="stream-alt-item"]"#).unwrap();
        let free = Selector::parse(".stream-alt-free-badge").unwrap();
        let title = Selector::parse("span.stream-alt-name").unwrap();
        let mut entries = document.select(&menu).peekable();
        // A menu with only paid or malformed entries must not trigger the fallback.
        if entries.peek().is_none() && html.contains("se-player-root") {
            return vec![(game.path.clone(), game.sport.clone())];
        }
        let mut result = Vec::new();
        for link in entries {
            if !class(link, "stream-alt-item")
                || class(link, "stream-alt-item-pro")
                || link.select(&free).next().is_none()
            {
                continue;
            }
            let Some(path) = link.attr("href") else {
                continue;
            };
            if !path.strip_prefix(&game.path).is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
            }) {
                continue;
            }
            let Some(name) = link
                .select(&title)
                .next()
                .map(label)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if let Some((_, previous)) = result.iter_mut().find(|(p, _)| p == path) {
                *previous = name;
            } else {
                result.push((path.to_owned(), name));
            }
        }
        result
    }

    pub fn broadcasts(mirrors: &[String], game: &Event) -> Result<Vec<Broadcast>> {
        discover(mirrors, game, None)
    }

    pub fn broadcasts_progressive(
        mirrors: &[String],
        game: &Event,
        ready: &(dyn Fn(Broadcast) + Sync),
    ) -> Result<Vec<Broadcast>> {
        discover(mirrors, game, Some(ready))
    }

    fn discover(
        mirrors: &[String],
        game: &Event,
        ready: Option<&(dyn Fn(Broadcast) + Sync)>,
    ) -> Result<Vec<Broadcast>> {
        let player = Player::default();
        let menu = |mirror: &str| {
            Visit::new(mirrors)
                .ok()?
                .page(&format!("{mirror}{}", game.path))
                .ok()
        };
        Ok(collect(
            mirrors,
            game,
            menu,
            |option, page| player.resolve(option, page),
            ready,
        ))
    }

    fn collect(
        mirrors: &[String],
        game: &Event,
        menu: impl Fn(&str) -> Option<(String, String)> + Sync,
        select: impl Fn(&Backup, Option<&str>) -> Option<PlaylistUrl> + Sync,
        ready: Option<&(dyn Fn(Broadcast) + Sync)>,
    ) -> Vec<Broadcast> {
        if game.premium {
            return Vec::new();
        }
        let mut seen = HashSet::new();
        let unique: Vec<_> = mirrors.iter().filter(|m| seen.insert(*m)).collect();
        let announced = Once::new();
        let first_alternate = OnceLock::new();
        let checked = Mutex::new(HashMap::new());
        let resolve = |option: &Backup, page: &str| {
            // A redirect can return an origin we already checked. Share positive
            // and negative answers across the early and directory-ordered passes.
            let slot = checked
                .lock()
                .unwrap()
                .entry((option.origin.clone(), option.path.clone()))
                .or_insert_with(|| Arc::new(OnceLock::new()))
                .clone();
            slot.get_or_init(|| {
                let url = select(option, (option.number() == "1").then_some(page))?;
                if let Some(ready) = ready {
                    announced.call_once(|| {
                        ready(Broadcast {
                            name: option.name.clone(),
                            url: PlaylistUrl {
                                preview: Some(Arc::new(option.clone())),
                                ..url.clone()
                            },
                            backups: Vec::new(),
                        })
                    });
                }
                Some(url)
            })
            .clone()
        };
        let menus: Vec<_> = unique
            .par_iter()
            .enumerate()
            .map(|(index, mirror)| {
                let (origin, page) = menu(mirror)?;
                if !is_mirror(&origin) {
                    return None;
                }
                let options: Vec<_> = choices(game, &page)
                    .into_iter()
                    .map(|(path, name)| Backup {
                        origin: origin.clone(),
                        path,
                        name,
                    })
                    .collect();
                if ready.is_some() && !announced.is_completed() && !options.is_empty() {
                    // The preferred mirror's choices must be checked anyway.
                    // If it is slow or unavailable, let the fastest alternate
                    // try its in-page player first, stopping at the first hit.
                    if index == 0 {
                        options
                            .par_iter()
                            .find_map_any(|option| resolve(option, &page));
                    } else if first_alternate.set(()).is_ok() {
                        let (default, others) = (
                            options.iter().filter(|o| o.number() == "1"),
                            options.iter().filter(|o| o.number() != "1"),
                        );
                        default
                            .chain(others)
                            .take_while(|_| !announced.is_completed())
                            .find_map(|option| resolve(option, &page));
                    }
                }
                Some((origin, page, options))
            })
            .collect();
        let mut pages = HashMap::new();
        let mut groups: Vec<Vec<Backup>> = Vec::new();
        let mut indexes = HashMap::new();
        for (origin, page, options) in menus.into_iter().flatten() {
            if pages.contains_key(&origin) {
                continue;
            }
            // Match both label and number. Mirrors sometimes reuse a number for
            // different broadcasts, or a label for several independent feeds.
            for option in options {
                let index = indexes
                    .entry((option.number().to_owned(), option.name.to_lowercase()))
                    .or_insert_with(|| {
                        groups.push(Vec::new());
                        groups.len() - 1
                    });
                groups[*index].push(option);
            }
            pages.insert(origin, page);
        }
        let working: Vec<_> = groups
            .par_iter()
            .map(|options| {
                options.iter().enumerate().find_map(|(index, option)| {
                    resolve(option, &pages[&option.origin]).map(|url| (url, &options[index..]))
                })
            })
            .collect();

        let mut feeds: Vec<Broadcast> = Vec::new();
        let mut labels = HashSet::new();
        for (url, options) in working.into_iter().flatten() {
            if let Some(feed) = feeds.iter_mut().find(|feed| feed.url == url) {
                feed.backups.extend_from_slice(options);
                continue;
            }
            let mut name = options[0].name.clone();
            let mut suffix = 2;
            while !labels.insert(name.to_lowercase()) {
                name = format!("{} ({suffix})", options[0].name);
                suffix += 1;
            }
            feeds.push(Broadcast {
                name,
                url,
                backups: options[1..].to_owned(),
            });
        }
        feeds
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[cfg(not(target_os = "android"))]
        #[test]
        fn prefers_node_beside_the_worker_and_falls_back_to_path() {
            use std::env::consts::EXE_SUFFIX;
            use std::fs;

            let dir =
                std::env::temp_dir().join(format!("StreamEast test {}", rand::random::<u64>()));
            fs::create_dir(&dir).unwrap();
            let worker = dir.join(format!("streameast{EXE_SUFFIX}"));
            let node = dir.join(format!("node{EXE_SUFFIX}"));
            assert_eq!(node_executable(&worker), Path::new("node"));
            fs::write(&node, []).unwrap();
            assert_eq!(node_executable(&worker), node);
            fs::remove_file(node).unwrap();
            fs::remove_dir(dir).unwrap();
        }

        fn collect(
            mirrors: &[String],
            game: &Event,
            menu: impl Fn(&str) -> Option<(String, String)> + Sync,
            select: impl Fn(&Backup, Option<&str>) -> Option<PlaylistUrl> + Sync,
        ) -> Vec<Broadcast> {
            super::collect(mirrors, game, menu, select, None)
        }

        const FIRST: &str = "https://www.streameast.ga";
        const NEXT: &str = "https://www.streameast.ch";

        fn game() -> Event {
            Event::new("/nba/final/", "Blue vs Gold", "NBA", true)
        }

        fn entry(number: &str, name: &str) -> String {
            format!(
                "<a href='/nba/final/{number}' class='stream-alt-item'><span class='stream-alt-free-badge'></span><span class='stream-alt-name'>{name}</span></a>"
            )
        }

        #[test]
        fn first_free_feed_is_ready_while_preferred_menu_is_still_loading() {
            let mirrors = [FIRST.into(), NEXT.into()];
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(mirrors.len())
                .build()
                .unwrap();
            let (signal, wait) = std::sync::mpsc::channel();
            let wait = Mutex::new(wait);
            let checks = Mutex::new(HashSet::new());
            let feeds = pool.install(|| {
                super::collect(
                    &mirrors,
                    &game(),
                    |origin| {
                        if origin == FIRST {
                            let early: Broadcast = wait
                                .lock()
                                .unwrap()
                                .recv_timeout(crate::catalog::SOCKET_TIMEOUT)
                                .unwrap();
                            assert_eq!(early.name, "Primary");
                            assert_eq!(early.url, "fast");
                            let option = early.url.preview.as_deref().unwrap();
                            assert_eq!(option.origin, NEXT);
                            assert_eq!(option.path, "/nba/final/1");
                            assert_eq!(option.name, "Primary");
                            assert!(early.backups.is_empty());
                        }
                        Some((origin.into(), entry("1", "Primary")))
                    },
                    |option, page| {
                        assert!(page.is_some());
                        assert!(checks.lock().unwrap().insert(option.origin.clone()));
                        Some(
                            if option.origin == FIRST {
                                "preferred"
                            } else {
                                "fast"
                            }
                            .into(),
                        )
                    },
                    Some(&|feed| signal.send(feed).unwrap()),
                )
            });
            assert_eq!(checks.lock().unwrap().len(), 2);
            assert_eq!(feeds.len(), 1);
            assert_eq!(feeds[0].url, "preferred");
            assert_eq!(feeds[0].backups[0].origin, NEXT);
            assert!(wait.into_inner().unwrap().try_recv().is_err());
        }

        #[test]
        fn failed_preferred_player_does_not_wait_for_the_slowest_menu() {
            let mirrors = [
                FIRST.into(),
                NEXT.into(),
                "https://www.streameast.cc".into(),
            ];
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(mirrors.len())
                .build()
                .unwrap();
            let (signal, wait) = std::sync::mpsc::channel();
            let wait = Mutex::new(wait);
            let checks = Mutex::new(HashSet::new());
            let feeds = pool.install(|| {
                super::collect(
                    &mirrors,
                    &game(),
                    |origin| {
                        if origin == mirrors[2] {
                            let early: Broadcast = wait
                                .lock()
                                .unwrap()
                                .recv_timeout(crate::catalog::SOCKET_TIMEOUT)
                                .unwrap();
                            assert_eq!(early.url, "alternate");
                            return None;
                        }
                        Some((origin.into(), entry("1", "Primary")))
                    },
                    |option, _| {
                        assert!(checks.lock().unwrap().insert(option.origin.clone()));
                        (option.origin == NEXT).then(|| "alternate".into())
                    },
                    Some(&|feed| signal.send(feed).unwrap()),
                )
            });
            assert_eq!(checks.lock().unwrap().len(), 2);
            assert_eq!(feeds.len(), 1);
            assert_eq!(feeds[0].url, "alternate");
        }

        #[test]
        fn early_lookup_reuses_results_and_announces_only_a_working_choice() {
            for available in [true, false] {
                let checks = Mutex::new(HashSet::new());
                let sent = Mutex::new(Vec::new());
                let paid = entry("2", "Paid")
                    .replace("stream-alt-item", "stream-alt-item stream-alt-item-pro");
                let page = entry("1", "Offline") + &paid + &entry("3", "Other");
                let feeds = super::collect(
                    &[FIRST.into(), FIRST.into()],
                    &game(),
                    |host| Some((host.into(), page.clone())),
                    |option, _| {
                        assert_ne!(option.name, "Paid");
                        assert!(checks.lock().unwrap().insert(option.path.clone()));
                        (available && option.name == "Other").then(|| "live".into())
                    },
                    Some(&|feed| sent.lock().unwrap().push(feed)),
                );
                assert_eq!(checks.into_inner().unwrap().len(), 2);
                assert_eq!(feeds.len(), usize::from(available));
                assert_eq!(sent.into_inner().unwrap(), feeds);
            }
        }

        #[test]
        fn preserve_preferred_order_and_defer_mirrored_backups() {
            let preferred = entry("1", "Server 1") + &entry("2", "Blue");
            let secondary =
                entry("1", "  sERVER  1  ") + &entry("2", "Gold") + &entry("7", "Late addition");
            let menu = |origin: &str| {
                Some((
                    origin.to_string(),
                    if origin == FIRST {
                        preferred.clone()
                    } else {
                        secondary.clone()
                    },
                ))
            };
            let feeds = collect(
                &[FIRST.into(), NEXT.into()],
                &game(),
                menu,
                |option, first| {
                    if option.path.ends_with("/1") {
                        assert_eq!(first, Some(preferred.as_str()));
                    } else {
                        assert!(first.is_none());
                    }
                    Some(option.name.clone().into())
                },
            );
            assert_eq!(
                feeds.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
                ["Server 1", "Blue", "Gold", "Late addition"]
            );
            assert_eq!(feeds[0].backups.len(), 1);
            assert_eq!(feeds[0].backups[0].origin, NEXT);
        }

        #[test]
        fn different_labels_can_share_a_playlist_or_reuse_a_number() {
            let mirrors = [FIRST.into(), NEXT.into()];
            let menu = |origin: &str| {
                Some((
                    origin.to_owned(),
                    entry("1", if origin == FIRST { "Home" } else { "Away" }),
                ))
            };
            let feeds = collect(&mirrors, &game(), menu, |_, _| Some("shared".into()));
            assert_eq!(feeds.len(), 1);
            assert_eq!(feeds[0].name, "Home");
            assert_eq!(feeds[0].backups[0].origin, NEXT);

            let feeds = collect(
                &mirrors,
                &game(),
                |origin| {
                    Some((
                        origin.to_owned(),
                        entry(if origin == FIRST { "1" } else { "2" }, "Local"),
                    ))
                },
                |option, _| Some(option.origin.clone().into()),
            );
            assert_eq!(feeds.len(), 2);
            assert_eq!(feeds[0].name, "Local");
            assert_eq!(feeds[1].name, "Local (2)");
        }

        #[test]
        fn retry_unavailable_choice_but_ignore_failed_unrelated_servers() {
            let page = entry("1", "Primary") + &entry("4", "Offline");
            let feeds = collect(
                &[FIRST.into(), NEXT.into()],
                &game(),
                |s| Some((s.into(), page.clone())),
                |option, _| {
                    (option.origin == NEXT && option.path.ends_with("/1")).then(|| "live".into())
                },
            );
            assert_eq!(
                feeds,
                [Broadcast {
                    name: "Primary".into(),
                    url: "live".into(),
                    backups: vec![]
                }]
            );
        }

        #[test]
        fn menu_only_primary_uses_its_advertised_page() {
            let inline = r#"<script src="/js/se-es-main.js"></script>
                <script>var _seEsBoot = {"hs":"https://hs.embedse.com/v/hs"};</script>"#;
            for has_player in [false, true] {
                let mut page = entry("1", "Free");
                if has_player {
                    page.push_str(inline);
                }
                let feeds = collect(
                    &[FIRST.into()],
                    &game(),
                    |origin| Some((origin.into(), page.clone())),
                    |option, first| {
                        Player::configuration(option, first, |url| {
                            assert!(!has_player);
                            assert_eq!(url, format!("{FIRST}/nba/final/1"));
                            Some((FIRST.into(), inline.into()))
                        })?;
                        Some("live".into())
                    },
                );
                assert_eq!(feeds.len(), 1);
                assert_eq!(feeds[0].url, "live");
            }
        }

        #[test]
        fn deferred_inline_mirrors_reopen_the_game_page() {
            let inline = r#"<div id="se-player-root"></div><script src="/js/se-es-main.js"></script>
                <script>var _seEsBoot = {"hs":"https://hs.embedse.com/v/hs"};</script>"#;
            for first in [inline.to_owned(), entry("1", "NBA")] {
                let feeds = collect(
                    &[FIRST.into(), NEXT.into()],
                    &game(),
                    |origin| {
                        Some((
                            origin.into(),
                            if origin == FIRST {
                                first.clone()
                            } else {
                                inline.into()
                            },
                        ))
                    },
                    |option, page| {
                        assert_eq!(option.origin, FIRST);
                        assert_eq!(page, Some(first.as_str()));
                        Some("live".into())
                    },
                );
                assert_eq!(feeds.len(), 1);
                let backup = &feeds[0].backups[0];
                let config = Player::configuration(backup, None, |url| {
                    assert_eq!(url, format!("{NEXT}/nba/final/"));
                    Some((NEXT.into(), inline.into()))
                });
                assert!(config.is_some());
            }
        }

        #[test]
        fn only_resolve_free_choices_belonging_to_the_requested_game() {
            let paid =
                entry("1", "Pro").replace("stream-alt-item", "stream-alt-item stream-alt-item-pro");
            let root = "<div id='se-player-root'></div>";
            assert!(choices(&game(), &format!("{root}{paid}")).is_empty());
            let feeds = collect(
                &[FIRST.into()],
                &game(),
                |origin| Some((origin.into(), root.into())),
                |option, first| {
                    Player::configuration(option, first, |_| panic!("no advertised link"))?;
                    Some("live".into())
                },
            );
            assert!(feeds.is_empty());
            let html = paid
                + &entry("2", "TV &amp; HD")
                + &entry("3", "Wrong game").replace("final/", "different/")
                + &entry("4?foo", "Malformed")
                + &entry("6", "No badge").replace("stream-alt-free-badge", "other");
            assert_eq!(
                choices(&game(), &html),
                [("/nba/final/2".into(), "TV & HD".into())]
            );
            assert_eq!(
                choices(&game(), root),
                [("/nba/final/".into(), "NBA".into())]
            );
            let mut locked = game();
            locked.premium = true;
            assert!(
                collect(
                    &[FIRST.into()],
                    &locked,
                    |_| unreachable!(),
                    |_, _| unreachable!()
                )
                .is_empty()
            );
        }

        #[test]
        fn script_failures_are_shared_until_the_next_discovery() {
            use std::sync::atomic::{AtomicUsize, Ordering};

            let url = "https://streameast.invalid/js/se-es-main.js";
            let attempts = AtomicUsize::new(0);
            let load = |_: &str| {
                if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                    anyhow::bail!("offline");
                }
                Ok("window.seEsMain = () => {};".into())
            };
            let player = Player::default();
            let read = || player.script(url, load);
            let (first, second) = rayon::join(read, read);
            assert!(first.is_none() && second.is_none());
            assert_eq!(attempts.load(Ordering::Relaxed), 1);

            // A fresh discovery retries, but still rejects the unrecognized script.
            let next = Player::default();
            assert!(next.script(url, load).is_none());
            assert!(next.script(url, load).is_none());
            assert_eq!(attempts.load(Ordering::Relaxed), 2);
            assert!(diagnostics::snapshot().as_array().unwrap().contains(&serde_json::json!({
                "reason": "Player download or version error", "host": "streameast.invalid", "count": 2
            })));
        }

        #[test]
        fn validate_endpoint_before_loading_any_script() {
            let html = r#"<script src="/js/se-es-main.js?a=1&amp;b=2"></script>
            <script>var _seEsBoot = {"hs":"https://hs.embedse.com/v/hs"};</script>"#;
            let (script, _) = player_config(FIRST, html).unwrap();
            assert_eq!(script, format!("{FIRST}/js/se-es-main.js?a=1&b=2"));
            assert!(
                player_config(FIRST, &html.replace("hs.embedse.com", "other.invalid")).is_none()
            );
            assert!(player_config(FIRST, &html.replace("se-es-main.js", "different.js")).is_none());
        }

        #[test]
        fn diagnostics_ignore_private_frame_urls() {
            let html = r#"<iframe src="https://auth.streamea.st/" style="display: none"></iframe>
          <iframe title="Live chat" src="https://chat.example"></iframe>
          <iframe src="https://video.example/ClearKeyEmbed.php?private=hidden"></iframe>"#;
            assert!(player_config(NEXT, html).is_none());
            let rows = diagnostics::snapshot();
            assert!(
                rows.as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["reason"] == "Unsupported protected player"
                        && r["host"] == "video.example")
            );
            assert!(!rows.to_string().contains("private=hidden"));
        }
    }
}
