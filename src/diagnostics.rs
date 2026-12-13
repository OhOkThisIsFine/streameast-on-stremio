//! Session-only counters. Never include upstream paths, query strings or response text.
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex},
};
use url::Url;

type Counts = BTreeMap<(String, String), u64>;
static COUNTS: LazyLock<Mutex<Counts>> = LazyLock::new(Default::default);
pub fn report(issue: &str, source: &str) {
    static DNS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z][a-z0-9-]*$").unwrap()
    });
    static REASON: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z _-]*$").unwrap());
    let host = Url::parse(source)
        .ok()
        .filter(|u| matches!(u.scheme(), "https" | "http"))
        .and_then(|u| u.host_str().map(|h| h.trim_end_matches('.').to_owned()))
        .filter(|h| DNS.is_match(h))
        .unwrap_or_default();
    let reason = if REASON.is_match(issue) {
        issue
    } else {
        "Unsupported source"
    };
    *COUNTS
        .lock()
        .unwrap()
        .entry((reason.to_owned(), host))
        .or_default() += 1;
}
pub fn snapshot() -> Value {
    Value::Array(
        COUNTS
            .lock()
            .unwrap()
            .iter()
            .map(|((reason, host), count)| json!({"reason": reason, "host":host, "count":count}))
            .collect(),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn omits_path_and_parameters() {
        report("Example issue", "https://media.example/path?info=omitted");
        assert!(
            snapshot()
                .as_array()
                .unwrap()
                .contains(&json!({"reason":"Example issue","host":"media.example","count":1}))
        );
    }
}
