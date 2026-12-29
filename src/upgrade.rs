//! A game keeps its original loopback address. Between media requests the URL
//! owner can move the engine to a new local binary without restarting the player.
mod pipe;

use crate::engine::Engine;
use anyhow::{Result, ensure};
use bytes::Bytes;
use pipe::Remote;
pub use pipe::serve_worker;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

fn digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn selection(root: &Path, file: &str) -> Option<String> {
    let data = fs::read_to_string(root.join(file)).ok()?;
    let key = data.trim();
    digest(key).then(|| key.to_ascii_lowercase())
}

/// Only a launched releases/<digest>/streameast.exe follows the installer.
pub fn installed_release(exe: &Path) -> Option<(PathBuf, String)> {
    let dir = exe.parent()?;
    let key = dir.file_name()?.to_str()?;
    let releases = dir.parent()?;
    if releases.file_name()? != "releases" || !digest(key) {
        return None;
    }
    Some((releases.parent()?.to_owned(), key.to_ascii_lowercase()))
}

/// Both catalog and playback workers use the same validated local release.
pub fn worker_command(root: &Path, release: &str) -> Result<Command> {
    ensure!(digest(release), "Invalid release");
    let dir = root.join("releases").join(release);
    let exe = dir.join("streameast.exe");
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(&exe)?, &mut hash)?;
    ensure!(
        format!("{:x}", hash.finalize()) == release,
        "Release digest mismatch"
    );
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    Ok(cmd)
}

enum Backend {
    Local(Arc<Engine>),
    Child(Remote),
}

#[derive(Default)]
struct Progress {
    discovering: bool,
    requests: usize,
    revision: u64,
    updating: bool,
    recheck: bool,
    updates: u64,
    failures: u64,
    rejected: Option<String>,
}

struct Running {
    engine: Arc<Backend>,
    release: String,
    progress: Progress,
}

pub(crate) struct Playback {
    root: Option<PathBuf>,
    current: Mutex<Running>,
}

impl Playback {
    // A transfer must include the full set of backups. Hold off on moving
    // a provisional engine until its discovery task has attached them.
    pub fn preview(engine: Arc<Engine>, installed: Option<(PathBuf, String)>) -> Arc<Self> {
        engine.begin_discovery();
        let playback = Self::new(engine, installed);
        playback.current.lock().unwrap().progress.discovering = true;
        playback
    }

    pub fn finish_discovery(&self, sources: Vec<crate::provider::Broadcast>) {
        if let Backend::Local(engine) = &*self.engine() {
            engine.merge_sources(sources);
        }
        self.current.lock().unwrap().progress.discovering = false;
    }

    pub fn new(engine: Arc<Engine>, installed: Option<(PathBuf, String)>) -> Arc<Self> {
        let (root, release) = installed.unzip();
        Arc::new(Self {
            root,
            current: Mutex::new(Running {
                engine: Arc::new(Backend::Local(engine)),
                release: release.unwrap_or_default(),
                progress: Progress::default(),
            }),
        })
    }

    fn engine(&self) -> Arc<Backend> {
        self.current.lock().unwrap().engine.clone()
    }

    // No network call or transfer of video bytes holds the routing lock.
    fn request<T>(&self, f: impl FnOnce(&Backend) -> Result<T>) -> Result<T> {
        let engine = {
            let mut current = self.current.lock().unwrap();
            current.progress.requests += 1;
            current.progress.revision += 1;
            current.engine.clone()
        };
        let result = f(&engine);
        self.current.lock().unwrap().progress.requests -= 1;
        result
    }

    // Some players request a new segment immediately after every refresh.
    // Check after both requests so a local transfer can also use the quiet
    // interval following that segment, without a background polling timer.
    fn check_update(self: &Arc<Self>) {
        if let Some(root) = &self.root
            && let Some(key) = selection(root, "current.txt")
        {
            self.schedule(root, key);
        }
    }

    pub fn playlist(self: &Arc<Self>) -> Result<String> {
        let result = self.request(|engine| match engine {
            Backend::Local(e) => e.playlist(),
            Backend::Child(e) => Ok(String::from_utf8(e.call(pipe::PLAYLIST, &[])?)?),
        });
        self.check_update();
        result
    }

    pub fn segment(self: &Arc<Self>, name: &str) -> Result<Bytes> {
        let result = self.request(|engine| match engine {
            Backend::Local(e) => e.segment(name),
            Backend::Child(e) => Ok(e.call(pipe::SEGMENT, name.as_bytes())?.into()),
        });
        self.check_update();
        result
    }

    pub fn segment_head(&self, name: &str) -> Result<Bytes> {
        self.request(|engine| match engine {
            Backend::Local(e) => e.segment_head(name),
            Backend::Child(e) => Ok(e.call(pipe::SEGMENT_HEAD, name.as_bytes())?.into()),
        })
    }

    pub fn active(&self) -> bool {
        let current = self.current.lock().unwrap();
        if current.progress.requests != 0 {
            return true;
        }
        match &*current.engine {
            Backend::Local(e) => e.active(),
            // Older workers' ACTIVE reply ignores previously advertised clips.
            // Their expiry deadline includes those clips as well as playback.
            Backend::Child(e) => Self::remote_expiry(e).is_some(),
        }
    }

    fn remote_expiry(worker: &Remote) -> Option<Duration> {
        let reply = worker.call(pipe::EXPIRE, &[]).ok()?;
        serde_json::from_slice(&reply).ok()?
    }

    // Keep the idle check and expiry atomic with request registration and
    // handoff. EXPIRE only prunes local state and returns the next deadline.
    pub fn expire(&self) -> Option<Duration> {
        let mut current = self.current.lock().unwrap();
        if current.progress.requests != 0 {
            // The server wakes expiry again after each media request.
            return None;
        }
        let next = match &*current.engine {
            Backend::Local(e) => {
                e.expire();
                e.expires_in()
            }
            Backend::Child(e) => Self::remote_expiry(e),
        };
        if next.is_none() {
            // An older snapshot must not reinstall a live session after expiry.
            current.progress.revision += 1;
        }
        next
    }

    pub fn status(&self) -> Value {
        let (engine, updates, failures, updating) = {
            let current = self.current.lock().unwrap();
            let p = &current.progress;
            (current.engine.clone(), p.updates, p.failures, p.updating)
        };
        let (mut state, version, pid) = match &*engine {
            Backend::Local(e) => (e.status(), env!("CARGO_PKG_VERSION"), std::process::id()),
            Backend::Child(e) => {
                let report = e
                    .call(pipe::STATUS, &[])
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or(Value::Null);
                (report, e.version.as_str(), e.pid())
            }
        };
        state["engineVersion"] = json!(version);
        state["enginePid"] = json!(pid);
        state["liveUpdates"] = json!(updates);
        state["rejectedUpdates"] = json!(failures);
        state["updating"] = json!(updating);
        state
    }

    fn schedule(self: &Arc<Self>, root: &Path, key: String) {
        {
            let mut current = self.current.lock().unwrap();
            if current.progress.discovering {
                return;
            }
            if current.progress.updating {
                // A playlist is commonly followed immediately by a segment.
                // Coalesce requests during startup into one fresh attempt so
                // the same request pattern cannot invalidate every transfer.
                current.progress.recheck = true;
                return;
            }
            if current.progress.rejected.as_ref() == Some(&key) {
                return;
            }
            current.progress.rejected = None;
            if key == current.release {
                return;
            }
            current.progress.updating = true;
        }
        let root = root.to_owned();
        let owner = self.clone();
        if thread::Builder::new()
            .name("live-update".into())
            .spawn(move || {
                loop {
                    let rejected = owner.migrate(&root, &key).is_err();
                    let mut current = owner.current.lock().unwrap();
                    let recheck = std::mem::take(&mut current.progress.recheck);
                    if recheck && !rejected && current.release != key {
                        continue;
                    }
                    if rejected {
                        current.progress.failures += 1;
                        current.progress.rejected = Some(key);
                    }
                    current.progress.updating = false;
                    break;
                }
            })
            .is_err()
        {
            self.current.lock().unwrap().progress.updating = false;
        }
    }

    fn migrate(&self, root: &Path, key: &str) -> Result<()> {
        if selection(root, "current.txt").as_deref() != Some(key) {
            return Ok(());
        }
        let command = worker_command(root, key)?;
        let (old, revision) = {
            let current = self.current.lock().unwrap();
            if current.progress.requests != 0 {
                return Ok(());
            }
            (current.engine.clone(), current.progress.revision)
        };
        let snapshot = match &*old {
            Backend::Local(e) => e.checkpoint(),
            Backend::Child(e) => e.call(pipe::EXPORT, &[]),
        };
        // A busy engine can decline a snapshot. Try on the next media request.
        let Ok(snapshot) = snapshot else {
            return Ok(());
        };
        let next = Remote::start(command, snapshot)?;
        if selection(root, "current.txt").as_deref() != Some(key) {
            return Ok(());
        }
        let mut current = self.current.lock().unwrap();
        if current.progress.revision != revision {
            // Even a failed player read may have changed the recovery plan.
            // A fresh snapshot is required before switching.
            return Ok(());
        }
        current.engine = Arc::new(Backend::Child(next));
        current.release = key.to_owned();
        current.progress.updates += 1;
        Ok(())
    }
}

#[test]
fn expiry_preserves_the_clock_during_a_segment_read() {
    check_expiry_during_read(false);
}

#[test]
fn expiry_preserves_the_clock_during_a_length_check() {
    check_expiry_during_read(true);
}

#[cfg(test)]
fn check_expiry_during_read(head: bool) {
    use crate::{buffer::Loader, catalog::SOCKET_TIMEOUT, provider::Broadcast, timing};
    use std::sync::{atomic::AtomicBool, mpsc};

    struct Feed(mpsc::Sender<()>, Mutex<mpsc::Receiver<()>>);
    impl Loader for Feed {
        fn read(&self, url: &str, _: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
            if url.ends_with(".m3u8") {
                let tick = 1.0 / timing::HZ as f64;
                return Ok(format!(
                    "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n\
                     #EXTINF:{tick},\n0.ts\n#EXTINF:{tick},\n1.ts\n#EXTINF:{tick},\n2.ts\n"
                )
                .into_bytes());
            }
            if url.ends_with("/2.ts") {
                self.0.send(())?;
                self.1.lock().unwrap().recv_timeout(SOCKET_TIMEOUT)?;
            }
            // The encoder restarts every segment at PTS zero.
            let mut packet = vec![
                0x47, 0x41, 0, 0x10, 0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5, 0x21, 0, 1, 0, 1,
            ];
            packet.resize(timing::PACKET, 0);
            Ok(packet)
        }
    }

    let (started, reading) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let feed = Broadcast {
        name: "Live".into(),
        url: "https://hs.embedse.com/live.m3u8".into(),
        backups: vec![],
    };
    let engine = Engine::new(vec![feed], Arc::new(Feed(started, Mutex::new(wait))));
    let playback = Playback::new(engine.clone(), None);
    let page = playback.playlist().unwrap();
    let mut names = page.lines().filter(|line| line.ends_with(".ts"));
    playback.segment(names.next().unwrap()).unwrap();
    // Segment 1 is prefetched. Only a player request can start segment 2.
    let last = names.next_back().unwrap();
    thread::scope(|scope| {
        let pending = scope.spawn(|| {
            if head {
                playback.segment_head(last).unwrap()
            } else {
                playback.segment(last).unwrap()
            }
        });
        reading.recv_timeout(SOCKET_TIMEOUT).unwrap();
        thread::sleep(engine.expires_in().unwrap());
        playback.expire();
        release.send(()).unwrap();
        let mut data = pending.join().unwrap();
        assert!(engine.active(), "expiry reset playback during a read");
        if head {
            // Checking the length neither consumes the clip nor resets the clock.
            assert_eq!(playback.status()["deliveredBytes"], timing::PACKET);
            data = playback.segment(last).unwrap();
        }
        assert_eq!(timing::first_video(&data), Some(2));
    });
    thread::sleep(engine.expires_in().unwrap());
    playback.expire();
    assert!(!playback.active());
}
