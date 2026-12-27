//! Extract event cards and navigation links from inert HTML.
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use std::{collections::HashSet, sync::LazyLock};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub path: String,
    pub name: String,
    pub sport: String,
    pub live: bool,
    pub start: Option<i64>,
    pub premium: bool,
}

impl Event {
    pub fn new(path: &str, name: &str, sport: &str, live: bool) -> Self {
        Self {
            path: path.into(),
            name: name.into(),
            sport: sport.into(),
            live,
            start: None,
            premium: false,
        }
    }
}

// Match the actual href before URL normalization. In particular, Unicode
// lookalikes, credentials, ports and arbitrary subdomains are not mirror names.
const MIRROR: &str =
    r"https://(?:(?:www|v[0-9]+)\.)?(?:the)?streameast\.(?:[a-z]+|(?:co|com|net|org)\.[a-z]{2})";

pub fn is_mirror(origin: &str) -> bool {
    static VALID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"(?i-u)^{MIRROR}$")).unwrap());
    VALID.is_match(origin)
}

pub(crate) fn class(node: ElementRef<'_>, name: &str) -> bool {
    node.attr("class")
        .is_some_and(|classes| classes.split_ascii_whitespace().any(|v| v == name))
}

pub(crate) fn label(node: ElementRef<'_>) -> String {
    node.text()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn event(card: ElementRef<'_>, heading: &str, link_class: &str) -> Option<Event> {
    static PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?i-u)^(?:{MIRROR})?(/([a-z0-9-]+)/[a-z0-9_-]+/)$"
        ))
        .unwrap()
    });
    let mut href = card.attr("href");
    let mut name = String::new();
    let mut live = class(card, "m-card--live");
    let mut time = card.attr("data-time");
    for element in card.descendent_elements() {
        match element.value().name() {
            "a" if class(element, link_class) => {
                href = element.attr("href");
                let link_name = match element.attr("aria-label").filter(|s| !s.trim().is_empty()) {
                    Some(text) => text.split_whitespace().collect::<Vec<_>>().join(" "),
                    None => label(element),
                };
                if !link_name.is_empty() {
                    name = link_name;
                }
            }
            "span" => {
                if name.is_empty() && class(element, "m-card__title") {
                    name = label(element);
                }
                time = element.attr("data-ts").or(time);
                live |= class(element, "live-status-badge");
            }
            _ => {}
        }
    }
    let captures = PATH.captures(href?)?;
    if name.is_empty() {
        return None;
    }
    let sport = if heading.is_empty() {
        captures[2].replace('-', " ").to_ascii_uppercase()
    } else {
        heading.into()
    };
    Some(Event {
        path: captures[1].to_owned(),
        name,
        sport,
        live,
        start: time.and_then(|value| value.trim().parse().ok()),
        premium: card.attr("data-pro-only") == Some("1"),
    })
}

fn in_mirror_card(node: ElementRef<'_>) -> bool {
    std::iter::once(node)
        .chain(node.ancestors().filter_map(ElementRef::wrap))
        .any(|parent| {
            matches!(parent.value().name(), "a" | "div")
                && (class(parent, "mirror-site-card") || class(parent, "mirror-link-content"))
        })
}

fn parse(document: &Html, directory: bool) -> (Vec<String>, Vec<Event>) {
    static ELEMENTS: LazyLock<Selector> =
        LazyLock::new(|| Selector::parse("a, h2, div.match-card, div.m-card").unwrap());
    static SPORT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^/[a-z0-9-]+-streams/$").unwrap());
    let (card_class, link_class) = if directory {
        ("match-card", "match-title-link")
    } else {
        ("m-card", "m-card__link")
    };
    let mut links = Vec::new();
    let mut events = Vec::new();
    let mut paths = HashSet::new();
    let mut heading = String::new();
    for element in document.select(&ELEMENTS) {
        if directory && element.value().name() == "h2" {
            heading = label(element);
        }
        if element.value().name() == "a"
            && let Some(href) = element.attr("href")
        {
            let origin = href.strip_suffix('/').unwrap_or(href);
            let link = if directory && is_mirror(origin) && in_mirror_card(element) {
                Some(origin.to_ascii_lowercase())
            } else if !directory && SPORT.is_match(href) {
                Some(href.to_owned())
            } else {
                None
            };
            if let Some(link) = link
                && !links.contains(&link)
            {
                links.push(link);
            }
        }
        if class(element, card_class)
            && let Some(game) = event(element, &heading, link_class)
            && paths.insert(game.path.clone())
        {
            events.push(game);
        }
    }
    (links, events)
}

pub fn parse_directory(html: &str) -> (Vec<String>, Vec<Event>) {
    parse(&Html::parse_document(html), true)
}

pub fn parse_mirror(html: &str) -> (Vec<String>, Vec<Event>) {
    parse(&Html::parse_document(html), false)
}

#[cfg(feature = "desktop")]
pub(crate) fn parse_listing(html: &str, home: bool) -> Option<(Vec<String>, Vec<Event>)> {
    static SCHEDULE: LazyLock<Selector> =
        LazyLock::new(|| Selector::parse(".se-live-matches, #se-live-matches").unwrap());
    let document = Html::parse_document(html);
    let (menu, games) = parse(&document, false);
    let valid = !games.is_empty()
        || if home {
            !menu.is_empty()
        } else {
            document.select(&SCHEDULE).next().is_some()
        };
    valid.then_some((menu, games))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_accepts_only_branded_origins_inside_mirror_cards() {
        let valid = [
            "https://streameast.co.uk",
            "https://v11.thestreameast.com.au",
            "https://www.streameast.live",
        ];
        let rejected = [
            "https://www.streameast.co.uk.invalid",
            "https://www.streameast.ga@unrelated.org",
            "https://streameast.ga:9090",
            "https://anotherstreameast.ga",
            "https://v3.streameast.ga/path",
            "http://streameast.ga",
            "https://streameast.ga//",
            "https://www.streameast.Kr",
        ];
        let mut html = valid
            .iter()
            .chain(rejected.iter())
            .map(|url| format!("<a class='mirror-site-card' href='{url}'></a>"))
            .collect::<String>();
        html.push_str("<div class='mirror-link-content'><a href='HTTPS://STREAMEAST.CO.UK/'></a></div><a href='https://streameast.ga/'>footer</a>");
        assert_eq!(parse_directory(&html).0, valid);
    }

    #[test]
    fn event_paths_are_independent_of_the_assigned_host() {
        let html = r#"<h2>New sport</h2>
        <div class="match-card"><a class="match-title-link" href="https://streameast.ga/nba/bucks-1/">
        Bucks &amp; <b>Grizzlies</b></a><span class="live-status-badge">Live</span></div>
        <div class="match-card"><a class="match-title-link" href="/nba/bucks-1/">duplicate</a></div>
        <div class="match-card"><a class="match-title-link" href="/nba/second/">Next</a>
        <span data-ts="1797120000"></span></div>"#;
        let games = parse_directory(html).1;
        assert_eq!(games.len(), 2);
        assert_eq!(
            games[0],
            Event::new("/nba/bucks-1/", "Bucks & Grizzlies", "New sport", true)
        );
        assert_eq!(games[1].start, Some(1797120000));
    }

    #[test]
    fn mirror_handles_linked_and_nested_cards() {
        let (links, games) = parse_mirror(
            r#"
        <a href="/other-events-streams/"></a><a href="/channels/"></a><a href="/other-events-streams/"></a>
        <a class="m-card m-card--live" href="/ufc/one/" data-time="1797112800">
          <div><span class="m-card__title">UFC</span></div></a>
        <div class="m-card" data-pro-only="1" data-time="invalid">
          <a class="m-card__link" href="/other-events/second/" aria-label="Two   teams"></a></div>
        "#,
        );
        assert_eq!(links, ["/other-events-streams/"]);
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].start, Some(1797112800));
        assert!(games[0].live);
        assert_eq!(games[1].sport, "OTHER EVENTS");
        assert_eq!(games[1].name, "Two teams");
        assert_eq!(games[1].start, None);
        assert!(games[1].premium);
    }

    #[test]
    fn mirror_uses_the_title_only_when_the_link_has_no_label() {
        let title = "<span class='m-card__title'>Final</span>";
        for (attrs, text, expected) in [
            ("", "", "Final"),
            ("aria-label='  '", " ", "Final"),
            ("aria-label='  '", "Game", "Game"),
            ("aria-label='Live game'", "Game", "Live game"),
        ] {
            let link = format!("<a class='m-card__link' href='/nba/final/' {attrs}>{text}</a>");
            for body in [format!("{title}{link}"), format!("{link}{title}")] {
                let html = format!("<div class='m-card'>{body}</div>");
                assert_eq!(
                    parse_mirror(&html).1,
                    [Event::new("/nba/final/", expected, "NBA", false)]
                );
            }
        }
    }

    #[test]
    fn reject_cross_site_and_malformed_paths() {
        for path in [
            "/nba/../",
            "//example.org/",
            "/nba/game/2",
            "/nba/game/?q",
            "https://example.org/nba/game/",
        ] {
            let html = format!(
                "<div class='m-card'><a class='m-card__link' aria-label='Bad' href='{path}'></a></div>"
            );
            assert!(parse_mirror(&html).1.is_empty());
        }
    }
}
