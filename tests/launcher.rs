//! Exercise real worker readiness and rollback only on ephemeral loopback ports.
//! No request here selects an event or asks for a live catalog.
#![cfg(feature = "desktop")]

#[path = "support/staging.rs"]
mod staging;
#[path = "../src/supervisor.rs"]
mod supervisor;
use reqwest::{Method, blocking::Client};
use serde_json::{Value, json};
use staging::Staging;
use std::{fs, io, net::TcpStream};
use supervisor::Supervisor;

#[test]
fn staged_update_preserves_older_ports_rejects_bad_builds_and_rolls_back() -> io::Result<()> {
    let site = Staging::new()?;
    let exe = env!("CARGO_BIN_EXE_streameast");
    let first = site.stage(exe, "")?;
    let second = site.stage(exe, "release-2")?;
    fs::write(site.root.join("previous.txt"), &first)?;
    site.select("../not-a-release")?;
    let server = Supervisor::bind(site.root.clone(), 0).unwrap();
    let base = format!("http://127.0.0.1:{}", server.port());
    let client = Client::builder().no_proxy().build().unwrap();
    let diagnostics = || {
        let result = client
            .get(format!("{base}/diagnostics.json"))
            .send()
            .unwrap();
        assert!(!result.headers().contains_key("access-control-allow-origin"));
        assert_eq!(result.headers()["cache-control"], "no-store");
        serde_json::from_slice::<Value>(&result.bytes().unwrap()).unwrap()
    };
    // Invalid resource type deliberately stops in routing, before discovery.
    let lookup = || {
        let res = client.get(format!("{base}/stream/invalid")).send().unwrap();
        assert_eq!(res.status(), 404);
        assert_eq!(res.headers()["access-control-allow-origin"], "*");
    };
    let old = diagnostics()["workerPort"].as_u64().unwrap() as u16;
    assert_ne!(old, server.port());
    let started = site.root.join("last-started.txt");
    assert_eq!(fs::read_to_string(&started)?, first);
    let manifest = client.head(format!("{base}/manifest.json")).send().unwrap();
    assert_eq!(manifest.status(), 200);
    assert!(manifest.bytes().unwrap().is_empty());
    let preflight = client
        .request(Method::OPTIONS, format!("{base}/manifest.json"))
        .send()
        .unwrap();
    assert_eq!(preflight.status(), 204);
    assert_eq!(
        preflight.headers()["access-control-allow-methods"],
        "GET, HEAD, OPTIONS"
    );
    assert_eq!(
        client
            .get(format!("{base}/live/invalid/index.m3u8"))
            .send()
            .unwrap()
            .status(),
        404
    );

    // Digest mismatch: an otherwise valid worker in the wrong release folder.
    let wrong = "0".repeat(64);
    let bad = site.root.join("releases").join(&wrong);
    fs::create_dir(&bad)?;
    fs::copy(exe, bad.join("streameast.exe"))?;
    site.select(&wrong)?;
    lookup();
    assert_eq!(diagnostics()["workerPorts"], json!([old]));

    // An incomplete install can be repaired without changing current.txt.
    let worker = site
        .root
        .join("releases")
        .join(&second)
        .join("streameast.exe");
    let staged = worker.with_extension("tmp");
    fs::rename(&worker, &staged)?;
    site.select(&second)?;
    lookup();
    assert_eq!(diagnostics()["workerPorts"], json!([old]));
    assert_eq!(fs::read_to_string(&started)?, first);
    fs::rename(staged, worker)?;
    assert_eq!(diagnostics()["workerPorts"], json!([old]));
    lookup();
    let updated = diagnostics();
    let new = updated["workerPort"].as_u64().unwrap() as u16;
    assert_ne!(new, old);
    assert_eq!(fs::read_to_string(&started)?, second);
    assert_eq!(updated["workerPorts"], json!([new, old]));
    assert!(
        client
            .get(format!("http://127.0.0.1:{old}/manifest.json"))
            .send()
            .unwrap()
            .status()
            .is_success()
    );
    site.select(&first)?;
    lookup();
    assert_eq!(diagnostics()["workerPorts"], json!([old, new]));
    assert_eq!(fs::read_to_string(&started)?, first);
    drop(server);
    for port in [old, new] {
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }
    // Setup can commit current.txt but fail to update a locked previous.txt.
    fs::remove_file(site.root.join("previous.txt"))?;
    site.select(&wrong)?;
    let server = Supervisor::bind(site.root.clone(), 0).unwrap();
    let manifest = client
        .get(format!("http://127.0.0.1:{}/manifest.json", server.port()))
        .send()
        .unwrap();
    assert!(manifest.status().is_success());
    Ok(())
}
