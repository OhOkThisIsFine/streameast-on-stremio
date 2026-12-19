//! Exercise real worker readiness and rollback only on ephemeral loopback ports.
//! No request here selects an event or asks for a live catalog.
#![cfg(feature = "desktop")]

#[path = "../src/supervisor.rs"]
mod supervisor;
use reqwest::{Method, blocking::Client};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    net::TcpStream,
    path::PathBuf,
};
use supervisor::Supervisor;

struct Staging(PathBuf);

impl Staging {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("streameast-launcher-{:x}", rand::random::<u128>()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("releases")).unwrap();
        Self(root)
    }

    fn stage(&self, marker: &[u8]) -> String {
        // A harmless trailer on the second test copy gives the same worker
        // behavior with a distinct digest. Never modify the Cargo executable.
        let tmp = self.0.join("candidate.exe");
        fs::copy(env!("CARGO_BIN_EXE_streameast"), &tmp).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&tmp)
            .unwrap()
            .write_all(marker)
            .unwrap();
        let mut digest = Sha256::new();
        io::copy(&mut fs::File::open(&tmp).unwrap(), &mut digest).unwrap();
        let key = format!("{:x}", digest.finalize());
        let dir = self.0.join("releases").join(&key);
        fs::create_dir(&dir).unwrap();
        fs::rename(tmp, dir.join("streameast.exe")).unwrap();
        key
    }

    fn select(&self, release: &str) {
        fs::write(self.0.join("current.txt"), release).unwrap();
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if self.0.parent() == Some(std::env::temp_dir().as_path())
            && self
                .0
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("streameast-launcher-")
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[test]
fn staged_update_preserves_older_ports_rejects_bad_builds_and_rolls_back() {
    let site = Staging::new();
    let first = site.stage(b"");
    let second = site.stage(b"release-2");
    fs::write(site.0.join("previous.txt"), &first).unwrap();
    site.select("../not-a-release");
    let server = Supervisor::bind(site.0.clone(), 0).unwrap();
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
    let bad = site.0.join("releases").join(&wrong);
    fs::create_dir(&bad).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_streameast"), bad.join("streameast.exe")).unwrap();
    site.select(&wrong);
    lookup();
    assert_eq!(diagnostics()["workerPorts"], json!([old]));

    // An incomplete install can be repaired without changing current.txt.
    let worker = site.0.join("releases").join(&second).join("streameast.exe");
    let staged = worker.with_extension("tmp");
    fs::rename(&worker, &staged).unwrap();
    site.select(&second);
    lookup();
    assert_eq!(diagnostics()["workerPorts"], json!([old]));
    fs::rename(staged, worker).unwrap();
    assert_eq!(diagnostics()["workerPorts"], json!([old]));
    lookup();
    let updated = diagnostics();
    let new = updated["workerPort"].as_u64().unwrap() as u16;
    assert_ne!(new, old);
    assert_eq!(updated["workerPorts"], json!([new, old]));
    assert!(
        client
            .get(format!("http://127.0.0.1:{old}/manifest.json"))
            .send()
            .unwrap()
            .status()
            .is_success()
    );
    site.select(&first);
    lookup();
    assert_eq!(diagnostics()["workerPorts"], json!([old, new]));
    drop(server);
    for port in [old, new] {
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }
}
