//! A player makes one stream lookup. Every later request uses its original URL.
//! Both sides run this binary with synthetic media, even after a real process swap.
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Url, blocking::Client};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Write},
    path::PathBuf,
    process,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Instant,
};
use streameast::{
    buffer::Loader,
    catalog::SOCKET_TIMEOUT,
    provider::Broadcast,
    schedule::Event,
    server::{Server, Source},
    timeline, timing, upgrade,
};

struct Staging(PathBuf);

impl Staging {
    fn new() -> Result<Self> {
        let root = env::temp_dir().join(format!("streameast-upgrade-{:x}", rand::random::<u128>()));
        fs::create_dir(&root)?;
        fs::create_dir(root.join("releases"))?;
        Ok(Self(root))
    }

    fn stage(&self, marker: &str) -> Result<String> {
        // Vary only an inert trailer, as in the launcher integration test.
        let tmp = self.0.join("candidate.exe");
        fs::copy(env::current_exe()?, &tmp)?;
        fs::OpenOptions::new()
            .append(true)
            .open(&tmp)?
            .write_all(marker.as_bytes())?;
        self.publish(tmp)
    }

    fn publish(&self, tmp: PathBuf) -> Result<String> {
        let mut hash = Sha256::new();
        io::copy(&mut fs::File::open(&tmp)?, &mut hash)?;
        let key = format!("{:x}", hash.finalize());
        let dir = self.0.join("releases").join(&key);
        fs::create_dir(&dir)?;
        fs::rename(tmp, dir.join("streameast.exe"))?;
        Ok(key)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if self.0.parent() == Some(env::temp_dir().as_path())
            && self
                .0
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("streameast-upgrade-")
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

const INDEX: &str = "https://hs.embedse.com/game.m3u8";
const SECONDS: u64 = SOCKET_TIMEOUT.as_secs();

struct Feed(PathBuf);

impl Loader for Feed {
    fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
        if url == INDEX {
            let edge: u64 = fs::read_to_string(self.0.join("edge"))?.parse()?;
            let mut playlist =
                format!("#EXTM3U\n#EXT-X-TARGETDURATION:{SECONDS}\n#EXT-X-MEDIA-SEQUENCE:0\n");
            for n in 0..=edge {
                playlist += &format!("#EXTINF:{SECONDS},\n{n}.ts\n");
            }
            return Ok(playlist.into_bytes());
        }
        ensure!(url.ends_with(".ts"));
        // Every clip's raw video clock resets to zero. Correct output requires
        // the predecessor's clock, even across repeated updates. Stamp its owner.
        let mut payload = vec![
            0x47, 0x41, 0, 0x10, 0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5, 0x21, 0, 1, 0, 1,
        ];
        payload.extend(process::id().to_le_bytes());
        payload.resize(timing::PACKET, 0);
        // Match the 17,775 TS packets observed in a UFC segment. Null
        // packets exercise multi-megabyte pipe writes without extra clocks.
        let mut padding = [0xff; timing::PACKET];
        padding[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
        payload.extend(padding.repeat(17_775 - 1));
        Ok(payload)
    }
}

#[derive(Default)]
struct Catalog {
    discoveries: AtomicUsize,
    lookups: AtomicUsize,
}

impl Source for Catalog {
    fn discover(&self) -> Result<(Vec<String>, Vec<Event>)> {
        self.discoveries.fetch_add(1, Ordering::Relaxed);
        Ok((
            vec![],
            vec![Event::new("/ufc/main/", "Fight Night", "UFC", true)],
        ))
    }
    fn broadcasts(&self, _: &[String], _: &Event) -> Result<Vec<Broadcast>> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        Ok(vec![Broadcast {
            name: "Main".into(),
            url: INDEX.into(),
            backups: vec![],
        }])
    }
}

fn main() -> Result<()> {
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(SOCKET_TIMEOUT)
        .build()?;
    if env::args().nth(1).as_deref() == Some("--playback-worker") {
        let path = env::current_exe()?;
        let dir = path.parent().unwrap();
        if dir.join("unsupported").exists() {
            return Ok(());
        }
        if let Ok(port) = fs::read_to_string(dir.join("gate")) {
            let port: u16 = port.parse()?;
            client
                .get(format!("http://127.0.0.1:{port}/ready"))
                .send()?
                .error_for_status()?;
        }
        return upgrade::serve_worker(Arc::new(Feed(
            dir.parent().unwrap().parent().unwrap().into(),
        )));
    }

    let staging = Staging::new()?;
    let root = &staging.0;
    let first = staging.stage("first")?;
    let second = staging.stage("second")?;
    let third = staging.stage("third")?;
    let corrupt = staging.stage("wrong digest")?;
    let unsupported = staging.stage("unsupported protocol")?;
    fs::OpenOptions::new()
        .append(true)
        .open(root.join("releases").join(&corrupt).join("streameast.exe"))?
        .write_all(b"corruption")?;
    fs::write(
        root.join("releases").join(&unsupported).join("unsupported"),
        b"",
    )?;
    fs::write(root.join("current.txt"), &first)?;
    fs::write(root.join("edge"), "0")?;

    let catalog = Arc::new(Catalog::default());
    let server = Server::with_source(0, catalog.clone(), Arc::new(Feed(root.clone())))?
        .with_updates(root.clone(), first);
    let listener = server.clone();
    let serving = thread::spawn(move || listener.serve());
    let base = Url::parse(&format!("http://127.0.0.1:{}/", server.port()))?;
    let read = |url: &Url| -> Result<_> {
        ensure!(url.origin() == base.origin());
        Ok(client
            .get(url.clone())
            .send()?
            .error_for_status()?
            .bytes()?)
    };
    let streams: Value = serde_json::from_slice(&read(
        &base.join("stream/tv/streameast%3Aufc%3Amain.json")?,
    )?)?;
    let live = Url::parse(
        streams["streams"][0]["url"]
            .as_str()
            .context("missing stream")?,
    )?;
    let playlist = || -> Result<_> {
        timeline::parse(std::str::from_utf8(&read(&live)?)?)?.context("missing media playlist")
    };
    let status = || -> Result<Value> {
        let report: Value = serde_json::from_slice(&read(&base.join("diagnostics.json")?)?)?;
        Ok(report["playback"][0].clone())
    };

    let settled = || -> Result<Value> {
        let start = Instant::now();
        loop {
            let state = status()?;
            if state["updating"] == false {
                return Ok(state);
            }
            if start.elapsed() >= SOCKET_TIMEOUT {
                bail!("Worker failed to settle: {state}");
            }
        }
    };
    let first_clip = read(&live.join(&playlist()?.segments.last().unwrap().name)?)?;
    assert_eq!(timing::first_video(&first_clip), Some(0));
    let mut pid = process::id();
    assert_eq!(status()?["enginePid"], pid);

    // Pause the candidate after export and before import. Playback must
    // continue, invalidating the stale candidate. The segment request during
    // startup should trigger a fresh transfer without another player request.
    let gate = tiny_http::Server::http(("127.0.0.1", 0)).map_err(|e| anyhow::anyhow!("{e}"))?;
    let marker = root.join("releases").join(&second).join("gate");
    fs::write(
        &marker,
        gate.server_addr().to_ip().unwrap().port().to_string(),
    )?;
    fs::write(root.join("edge"), "1")?;
    fs::write(root.join("current.txt"), &second)?;
    let mut last = live.join(&playlist()?.segments.last().unwrap().name)?;
    let waiting = gate
        .recv_timeout(SOCKET_TIMEOUT)?
        .context("candidate not running")?;
    let mut clip = read(&last)?;
    assert_eq!(&clip[18..22], &pid.to_le_bytes());
    assert_eq!(
        timing::first_video(&clip),
        Some(SECONDS as i64 * timing::HZ)
    );
    fs::remove_file(marker)?;
    waiting.respond(tiny_http::Response::empty(204))?;
    let state = settled()?;
    assert_ne!(state["enginePid"], pid);
    assert_eq!(state["liveUpdates"], 1);
    assert_eq!(state["deliveredBytes"], first_clip.len() + clip.len());
    assert_eq!(state["rejectedUpdates"], 0);

    // Verify both successful updates, reject bad builds and roll back.
    for (edge, (key, updates, failures)) in [
        (&second, 1, 0),
        (&third, 2, 0),
        (&corrupt, 2, 1),
        (&unsupported, 2, 2),
        (&second, 3, 2),
    ]
    .into_iter()
    .enumerate()
    {
        fs::write(root.join("current.txt"), key)?;
        let before = playlist()?;
        assert_eq!(live.join(&before.segments.last().unwrap().name)?, last);
        let state = settled()?;
        assert_eq!(state["liveUpdates"], updates, "{state}");
        assert_eq!(state["rejectedUpdates"], failures, "{state}");
        assert_eq!(state["engineVersion"], env!("CARGO_PKG_VERSION"));
        let owner = u32::try_from(state["enginePid"].as_u64().context("missing engine PID")?)?;
        assert_eq!(owner == pid, key == &corrupt || key == &unsupported);
        pid = owner;
        assert_eq!(
            read(&last)?,
            clip,
            "cached segment was lost during migration"
        );

        let next = edge + 2;
        fs::write(root.join("edge"), next.to_string())?;
        let advanced = playlist()?;
        let item = advanced.segments.last().unwrap();
        assert_eq!(item.sequence, Some(next as u64));
        last = live.join(&item.name)?;
        let delivered = status()?["deliveredBytes"].clone();
        let head = client.head(last.clone()).send()?.error_for_status()?;
        assert_eq!(head.headers()["content-length"], clip.len().to_string());
        assert_eq!(status()?["deliveredBytes"], delivered);
        clip = read(&last)?;
        assert_eq!(
            &clip[18..22],
            &pid.to_le_bytes(),
            "wrong worker served media"
        );
        assert_eq!(
            timing::first_video(&clip),
            Some(next as i64 * SECONDS as i64 * timing::HZ)
        );
    }
    // Finish by loading the actual desktop executable via its production
    // entry point. Only request diagnostics after it takes over, so the real
    // HTTP loader can never contact a broadcast during this test.
    let tmp = root.join("desktop.exe");
    fs::copy(env!("CARGO_BIN_EXE_streameast"), &tmp)?;
    let desktop = staging.publish(tmp)?;
    let exe = root.join("releases").join(&desktop).join("streameast.exe");
    assert_eq!(
        upgrade::installed_release(&exe),
        Some((root.clone(), desktop.clone()))
    );
    assert!(upgrade::installed_release(&env::current_exe()?).is_none());
    let old = status()?;
    fs::write(root.join("current.txt"), &desktop)?;
    assert_eq!(read(&last)?, clip);
    let restored = settled()?;
    assert_ne!(restored["enginePid"], pid);
    assert_eq!(restored["liveUpdates"], 4);
    for field in [
        "engineVersion",
        "activeSource",
        "lastSequence",
        "deliveredBytes",
        "mediaBytes",
        "timestampCorrections",
    ] {
        assert_eq!(restored[field], old[field], "{field}");
    }
    assert_eq!(catalog.discoveries.load(Ordering::Relaxed), 1);
    assert_eq!(catalog.lookups.load(Ordering::Relaxed), 1);
    server.shutdown();
    serving.join().unwrap()?;
    println!(
        "One URL survived a stale transfer, two updates, two rejected builds, rollback and desktop worker activation."
    );
    Ok(())
}
