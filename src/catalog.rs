//! Current directory, anonymous page visits and ordered mirror fallback.
use std::time::Duration;

// A catalog plus the first game lookup took ten seconds on Dec 12, 2026.
// Preserve the existing network budget while migrating the desktop client.
pub const SOCKET_TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(feature = "desktop")]
pub(crate) use desktop::{AGENT, Visit};
#[cfg(feature = "desktop")]
pub use desktop::{DIRECTORY, discover};

#[cfg(feature = "desktop")]
mod desktop {
    use super::SOCKET_TIMEOUT;
    use crate::schedule::{Event, is_mirror, parse_directory, parse_listing};
    use anyhow::{Result, ensure};
    use rayon::prelude::*;
    use regex::Regex;
    use reqwest::{blocking::Client, redirect::Policy};
    use std::collections::{HashMap, HashSet};
    use std::sync::LazyLock;
    use url::Url;

    pub const DIRECTORY: &str = "https://gostreameast.link/";
    pub(crate) const AGENT: &str = "StreamEast-on-Stremio/1.0";

    fn site(origin: &str) -> String {
        static ALIAS: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^https://(?:www|v[0-9]+)\.").unwrap());
        ALIAS.replace(origin, "https://").into_owned()
    }

    fn origin(url: &Url) -> Option<String> {
        (url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none())
        .then(|| url.origin().ascii_serialization())
    }

    #[derive(Clone)]
    struct Sites(HashSet<String>);

    impl Sites {
        fn new(mirrors: &[String]) -> Self {
            Self(mirrors.iter().map(|m| site(m)).collect())
        }

        fn permits(&self, source: &str, target: &str) -> bool {
            let from = site(source);
            let to = site(target);
            if from == DIRECTORY.trim_end_matches('/') && from == to {
                return true;
            }
            is_mirror(source)
                && is_mirror(target)
                && if self.0.is_empty() {
                    from == to
                } else {
                    self.0.contains(&from) && self.0.contains(&to)
                }
        }

        fn redirect(&self, history: &[Url], next: &Url) -> bool {
            let Some(source) = history.first().and_then(origin) else {
                return false;
            };
            let Some(target) = origin(next) else {
                return false;
            };
            // Only the normal anonymous round trip is permitted. The first request
            // still determines the allowed destinations after an intermediate hop.
            if target == "https://auth.streamea.st" {
                return is_mirror(&source)
                    && history
                        .last()
                        .and_then(origin)
                        .is_some_and(|from| self.permits(&source, &from));
            }
            self.permits(&source, &target)
        }
    }

    pub(crate) struct Visit {
        sites: Sites,
        http: Client,
    }

    impl Visit {
        pub(crate) fn new(mirrors: &[String]) -> Result<Self> {
            let sites = Sites::new(mirrors);
            let policy = sites.clone();
            let http = Client::builder()
                .user_agent(AGENT)
                .timeout(SOCKET_TIMEOUT)
                .referer(false)
                .cookie_store(true)
                .redirect(Policy::custom(move |attempt| {
                    if policy.redirect(attempt.previous(), attempt.url()) {
                        Policy::default().redirect(attempt)
                    } else {
                        attempt.error("Unexpected StreamEast destination")
                    }
                }))
                .build()?;
            Ok(Self { sites, http })
        }

        pub(crate) fn page(&self, url: &str) -> Result<(String, String)> {
            let url = Url::parse(url)?;
            let source = origin(&url).ok_or_else(|| anyhow::anyhow!("Invalid page origin"))?;
            ensure!(
                self.sites.permits(&source, &source),
                "Unexpected page origin"
            );
            let response = self.http.get(url).send()?;
            let destination =
                origin(response.url()).ok_or_else(|| anyhow::anyhow!("Invalid destination"))?;
            ensure!(
                self.sites.permits(&source, &destination),
                "Unexpected page destination"
            );
            Ok((destination, page_body(response)?))
        }
    }

    fn page_body(response: reqwest::blocking::Response) -> Result<String> {
        // A partial page can contain the schedule heading but omit all cards.
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "Unexpected page status {}",
            response.status()
        );
        Ok(response.text()?)
    }

    pub fn discover(preferred: &str) -> Result<(Vec<String>, Vec<Event>)> {
        let (_, directory) = Visit::new(&[])?.page(DIRECTORY)?;
        let (mirrors, games) = parse_directory(&directory);
        let visit = Visit::new(&mirrors)?;
        merge(mirrors, games, preferred, |url| visit.page(url))
    }

    struct Listing {
        origin: String,
        menu: Vec<String>,
        games: Vec<Event>,
    }

    fn merge(
        mut mirrors: Vec<String>,
        directory: Vec<Event>,
        preferred: &str,
        page: impl Fn(&str) -> Result<(String, String)> + Sync,
    ) -> Result<(Vec<String>, Vec<Event>)> {
        if !preferred.is_empty() {
            let preferred = preferred.to_ascii_lowercase();
            ensure!(
                mirrors.contains(&preferred),
                "Preferred mirror is not listed"
            );
            mirrors.sort_by_key(|s| *s != preferred);
        }
        ensure!(!mirrors.is_empty(), "No mirrors in directory");
        let sites = Sites::new(&mirrors);
        let load = |mirror: &str, path: &str| {
            let (origin, html) = page(&format!("{mirror}{path}")).ok()?;
            if !sites.permits(mirror, &origin) {
                return None;
            }
            let (menu, games) = parse_listing(&html, path == "/")?;
            Some(Listing {
                origin,
                menu,
                games,
            })
        };

        // Retain directory order even when the preferred host responds last.
        let listings: Vec<_> = mirrors.par_iter().map(|host| load(host, "/")).collect();
        let mut homes = Vec::new();
        let mut rows = Vec::new();
        let mut menus: Vec<(String, Vec<usize>)> = Vec::new();
        for listing in listings.into_iter().flatten() {
            if homes.contains(&listing.origin) {
                continue;
            }
            let index = homes.len();
            homes.push(listing.origin);
            rows.push(listing.games);
            for path in listing.menu {
                if let Some((_, owners)) = menus.iter_mut().find(|(p, _)| p == &path) {
                    owners.push(index);
                } else {
                    menus.push((path, vec![index]));
                }
            }
        }
        ensure!(!homes.is_empty(), "No usable StreamEast mirror");

        // Only retry a failed sport page on a mirror that advertised that menu.
        let additions: Vec<_> = menus
            .par_iter()
            .map(|(path, owners)| {
                owners.iter().find_map(|&index| {
                    let listing = load(&homes[index], path)?;
                    // A permitted sport alias need not also serve a home page.
                    Some((index, listing.games))
                })
            })
            .collect();
        // An empty sport schedule is still a successful visit. If every
        // request failed, a menu alone cannot replace the cached schedule.
        let sport_loaded = additions.iter().any(Option::is_some);
        for (index, games) in additions.into_iter().flatten() {
            rows[index].extend(games);
        }

        // Higher priority sources overwrite metadata at the original card position.
        let mut events = Vec::new();
        let mut positions = HashMap::new();
        for game in directory
            .into_iter()
            .chain(rows.into_iter().rev().flatten())
        {
            if let Some(&index) = positions.get(&game.path) {
                events[index] = game;
            } else {
                positions.insert(game.path.clone(), events.len());
                events.push(game);
            }
        }
        ensure!(
            sport_loaded || !events.is_empty(),
            "No usable StreamEast schedule"
        );
        events.retain(|event| !event.premium);
        events.sort_by(|a, b| {
            a.sport
                .cmp(&b.sport)
                .then_with(|| b.live.cmp(&a.live))
                .then_with(|| a.start.is_none().cmp(&b.start.is_none()))
                .then_with(|| a.start.cmp(&b.start))
        });
        Ok((homes, events))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::Mutex;

        const A: &str = "https://www.streameast.ga";
        const B: &str = "https://www.streameast.ch";
        const V: &str = "https://v2.streameast.ch";
        const C: &str = "https://thestreameast.co.uk";
        const NBA: &str = "<a href='/nba-streams/'></a>";

        fn card(id: &str, name: &str) -> String {
            format!(
                "<a class='m-card' href='/nba/{id}/'><span class='m-card__title'>{name}</span></a>"
            )
        }

        #[test]
        fn check_each_hop_including_anonymous_redirects() {
            let sites = Sites::new(&[A.into(), B.into()]);
            let redirects = |history: &[&str], to: &str| {
                sites.redirect(
                    &history
                        .iter()
                        .map(|s| Url::parse(s).unwrap())
                        .collect::<Vec<_>>(),
                    &Url::parse(to).unwrap(),
                )
            };
            let auth = "https://auth.streamea.st";
            assert!(redirects(&[A], V));
            assert!(redirects(&[A], auth));
            assert!(redirects(&[A, auth], V));
            assert!(redirects(&[DIRECTORY], "https://v5.gostreameast.link/"));
            for target in [
                C,
                "https://example.org/",
                "http://streameast.ga",
                DIRECTORY,
                "https://user@streameast.ga",
                "https://auth.streamea.st.other.invalid/",
            ] {
                assert!(!redirects(&[A, auth], target));
            }
            assert!(!redirects(&[DIRECTORY], A));
            assert!(!redirects(&[DIRECTORY], auth));
            assert!(!sites.permits(C, C));
            assert!(!sites.permits(A, auth));
            let same_site = Sites::new(&[]);
            assert!(same_site.permits(B, V));
            assert!(!same_site.permits(A, V));
        }

        #[test]
        fn group_by_sport_then_live_then_start_with_unknown_times_last() {
            let mut early = Event::new("/nba/early/", "Early", "NBA", false);
            early.start = Some(100);
            let mut late = Event::new("/nba/late/", "Late", "NBA", false);
            late.start = Some(200);
            let directory = vec![
                Event::new("/nfl/live/", "Football", "NFL", true),
                late,
                Event::new("/nba/live/", "Basketball", "NBA", true),
                early,
            ];
            let (_, games) = merge(vec![A.into()], directory, "", |_| {
                Ok((A.into(), card("tbd", "Unknown")))
            })
            .unwrap();
            assert_eq!(
                games.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
                ["Basketball", "Early", "Late", "Unknown", "Football"]
            );
        }

        #[test]
        fn a_partial_page_does_not_count_as_an_empty_schedule() {
            let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let url = format!("http://{}/nba-streams/", server.server_addr());
            let worker = std::thread::spawn(move || {
                for status in [206, 200] {
                    let response =
                        tiny_http::Response::from_string("<div class='se-live-matches'>")
                            .with_status_code(status);
                    server
                        .recv_timeout(SOCKET_TIMEOUT)
                        .unwrap()
                        .unwrap()
                        .respond(response)
                        .unwrap();
                }
            });
            let client = Client::builder()
                .no_proxy()
                .timeout(SOCKET_TIMEOUT)
                .build()
                .unwrap();
            let (_, games) = merge(vec![A.into(), B.into()], vec![], "", |page| {
                if page == format!("{A}/") || page == format!("{B}/") {
                    return Ok((page.trim_end_matches('/').into(), NBA.into()));
                }
                if page == format!("{A}/nba-streams/") {
                    return Ok((A.into(), page_body(client.get(&url).send()?)?));
                }
                Ok((B.into(), card("final", "Final")))
            })
            .unwrap();
            let empty = page_body(client.get(&url).send().unwrap()).unwrap();
            assert!(parse_listing(&empty, false).unwrap().1.is_empty());
            worker.join().unwrap();
            assert_eq!(games.len(), 1);
        }

        #[test]
        fn failed_sport_pages_do_not_report_an_empty_schedule() {
            let discover = |home: &str, sport: Option<&str>| {
                merge(vec![A.into()], vec![], "", |url| {
                    if url == format!("{A}/") {
                        return Ok((A.into(), format!("{NBA}{home}")));
                    }
                    assert_eq!(url, format!("{A}/nba-streams/"));
                    Ok((
                        A.into(),
                        sport.ok_or_else(|| anyhow::anyhow!("offline"))?.into(),
                    ))
                })
            };
            assert!(discover("", None).is_err());
            assert!(discover("", Some("<link href='/se-live-matches.css'>")).is_err());
            let empty = "<div class='se-live-matches'></div>";
            assert!(discover("", Some(empty)).unwrap().1.is_empty());
            let game = card("final", "Final");
            assert_eq!(discover(&game, None).unwrap().1.len(), 1);
            let paid = game.replace("<a ", "<a data-pro-only='1' ");
            assert!(discover(&paid, None).unwrap().1.is_empty());
        }

        #[test]
        fn sport_alias_and_blank_label_survive_a_failed_preferred_page() {
            let (_, games) = merge(vec![B.into(), A.into()], vec![], &A.to_uppercase(), |url| {
                if url == format!("{A}/") || url == format!("{B}/") {
                    return Ok((url.trim_end_matches('/').into(), NBA.into()));
                }
                if url == format!("{A}/nba-streams/") {
                    return Ok((A.into(), "<link href='/se-live-matches.css'>".into()));
                }
                assert_eq!(url, format!("{B}/nba-streams/"));
                Ok((V.into(), "<div class='m-card'><a class='m-card__link' aria-label='   ' href='/nba/final/'>Final</a></div>".into()))
            }).unwrap();
            assert_eq!(games, [Event::new("/nba/final/", "Final", "NBA", false)]);
        }

        #[test]
        fn merge_order_deduplication_and_sport_fallback() {
            let mut pages = HashMap::new();
            pages.insert(
                format!("{A}/"),
                (
                    A.into(),
                    format!("{NBA}{}{}", card("a", "First"), card("b", "Extra")),
                ),
            );
            pages.insert(
                format!("{B}/"),
                (
                    V.into(),
                    format!(
                        "{NBA}{}<a href='/nhl-streams/'></a>",
                        card("a", "Preferred")
                    ),
                ),
            );
            pages.insert(format!("{C}/"), (V.into(), NBA.into()));
            pages.insert(
                format!("{V}/nba-streams/"),
                (V.into(), "not a schedule".into()),
            );
            pages.insert(format!("{A}/nba-streams/"), (A.into(), card("c", "Third")));
            pages.insert(
                format!("{V}/nhl-streams/"),
                (V.into(), card("d", "Fourth").replace("/nba/", "/nhl/")),
            );
            let visits = Mutex::new(Vec::new());
            let (origins, games) = merge(vec![A.into(), B.into(), C.into()], vec![], B, |url| {
                visits.lock().unwrap().push(url.to_owned());
                Ok(pages[url].clone())
            })
            .unwrap();
            assert_eq!(origins, [V, A]);
            assert_eq!(
                games
                    .iter()
                    .map(|e| e.name.as_str())
                    .collect::<HashSet<_>>(),
                HashSet::from(["Preferred", "Extra", "Third", "Fourth"])
            );
            assert_eq!(visits.into_inner().unwrap().len(), pages.len());
        }

        #[test]
        fn ignore_inaccessible_and_unlisted_sites_and_filter_premium() {
            let directory = vec![Event::new("/nba/paid/", "Advertised", "NBA", false)];
            let (origins, games) = merge(vec![A.into(), B.into()], directory, "", |url| {
                if url == format!("{A}/") {
                    anyhow::bail!("offline");
                }
                if url == format!("{B}/") {
                    return Ok((V.into(), format!("{NBA}{}", card("final", "Upcoming"))));
                }
                let pro = card("paid", "Paywall").replace("<a ", "<a data-pro-only='1' ");
                let live = card("final", "Live").replace("m-card'", "m-card m-card--live'");
                Ok((V.into(), format!("{pro}{live}")))
            })
            .unwrap();
            assert_eq!(origins, [V]);
            assert_eq!(games, [Event::new("/nba/final/", "Live", "NBA", true)]);
            assert!(merge(vec![A.into()], vec![], B, |_| unreachable!()).is_err());
            assert!(merge(vec![A.into()], vec![], "", |_| Ok((C.into(), NBA.into()))).is_err());
        }
    }
}
