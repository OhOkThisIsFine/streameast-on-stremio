//! Coalesce demand with one segment of lookahead. Losing jobs stop on last release.
#[cfg(any(feature = "desktop", test))]
use crate::catalog::SOCKET_TIMEOUT;
use crate::{diagnostics, media};
#[cfg(feature = "desktop")]
use anyhow::ensure;
use anyhow::{Result, bail};
use bytes::Bytes;
#[cfg(feature = "desktop")]
use std::io::Read;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub trait Loader: Send + Sync {
    fn resolve(&self, _backup: &crate::provider::Backup) -> Option<crate::provider::PlaylistUrl> {
        None
    }
    fn read(&self, url: &str, stop: &AtomicBool, budget: Option<usize>) -> Result<Vec<u8>>;
    fn playlist(&self, url: &str) -> Result<Vec<u8>> {
        self.read(url, &AtomicBool::new(false), None)
    }
}
#[cfg(feature = "desktop")]
pub struct Http(reqwest::blocking::Client);
#[cfg(feature = "desktop")]
impl Http {
    pub fn new() -> Result<Self> {
        Ok(Self(
            reqwest::blocking::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(SOCKET_TIMEOUT)
                .build()?,
        ))
    }
}
#[cfg(feature = "desktop")]
impl Loader for Http {
    fn resolve(&self, backup: &crate::provider::Backup) -> Option<crate::provider::PlaylistUrl> {
        crate::provider::resolve(backup)
    }
    fn read(&self, url: &str, stop: &AtomicBool, budget: Option<usize>) -> Result<Vec<u8>> {
        let mut response = self.0.get(url).send()?;
        if response.status() == reqwest::StatusCode::FORBIDDEN {
            diagnostics::report("Media request forbidden", url);
        }
        // No byte range was requested. A 206 can have valid TS packets
        // and the right Content-Length for only part of a clip.
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "upstream unavailable"
        );
        let size = response.content_length();
        if let (Some(allowed), Some(expected)) = (budget, size)
            && expected > allowed as u64
        {
            return Err(SampleSize {
                spent: 0,
                required: expected,
            }
            .into());
        }
        let mut data = Vec::new();
        let mut chunk = [0; 8192]; // Same granularity as std::io::copy.
        loop {
            ensure!(!stop.load(Ordering::Relaxed), "cancelled");
            let available = budget.map_or(chunk.len(), |b| {
                b.saturating_sub(data.len()).min(chunk.len())
            });
            if available == 0 && size != Some(data.len() as u64) {
                return Err(SampleSize {
                    spent: data.len() as u64,
                    required: data.len() as u64 + 1,
                }
                .into());
            }
            let read = response.read(&mut chunk[..available])?;
            if read == 0 {
                break;
            }
            data.extend_from_slice(&chunk[..read]);
        }
        ensure!(
            size.is_none_or(|n| n == data.len() as u64),
            "truncated media"
        );
        Ok(data)
    }
}

#[derive(Debug)]
pub struct SampleSize {
    pub spent: u64,
    pub required: u64,
}
impl std::fmt::Display for SampleSize {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("sample exceeds remaining credit")
    }
}
impl std::error::Error for SampleSize {}

#[derive(Clone)]
pub struct Clip {
    pub bytes: Bytes,
    pub url: String,
    pub elapsed: f64,
}
type Outcome = Option<Clip>;
type Listener = mpsc::Sender<(bool, Outcome)>;
#[derive(Default)]
struct Slot {
    result: Option<Outcome>,
    listeners: Vec<(Listener, bool)>,
}
struct Job {
    stop: Arc<AtomicBool>,
    slot: Arc<Mutex<Slot>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
impl Job {
    fn subscribe(&self, tx: &Listener, backup: bool) {
        let mut slot = self.slot.lock().unwrap();
        if let Some(done) = &slot.result {
            let _ = tx.send((backup, done.clone()));
        } else {
            slot.listeners.push((tx.clone(), backup));
        }
    }
    fn finish(slot: &Mutex<Slot>, result: Outcome) {
        let mut state = slot.lock().unwrap();
        for (tx, backup) in state.listeners.drain(..) {
            let _ = tx.send((backup, result.clone()));
        }
        state.result = Some(result);
    }
}

// Two positions can use the same origin URL while both are still advertised.
// The second component keeps mirror and standby attempts independent.
type Key = (String, String);

pub struct Buffer {
    pub loader: Arc<dyn Loader>,
    cache: Mutex<HashMap<Key, Arc<Job>>>,
    pub transferred: Arc<AtomicU64>,
}
impl Buffer {
    pub fn new(loader: Arc<dyn Loader>) -> Self {
        Self {
            loader,
            cache: Mutex::default(),
            transferred: Arc::default(),
        }
    }
    pub fn retain(&self, keep: &[&str]) {
        self.retain_if(|_, url| keep.contains(&url));
    }
    pub(crate) fn retain_if(&self, keep: impl Fn(&str, &str) -> bool) {
        self.cache
            .lock()
            .unwrap()
            .retain(|(name, url), _| keep(name, url));
    }
    // A verified handoff can re-advertise a completed standby download
    // under a new name. Never promote a rescue from a different origin.
    pub(crate) fn share_clip(
        &self,
        from: &str,
        to: &str,
        url: &str,
        eligible: impl FnOnce(&Clip) -> bool,
    ) {
        let mut jobs = self.cache.lock().unwrap();
        let key = (to.into(), url.into());
        if jobs
            .get(&key)
            .is_some_and(|job| matches!(&job.slot.lock().unwrap().result, Some(Some(_))))
        {
            return;
        }
        if let Some(job) = jobs.get(&(from.into(), url.into())).cloned()
            && matches!(&job.slot.lock().unwrap().result,
                Some(Some(clip)) if clip.url == url && eligible(clip))
        {
            jobs.insert(key, job);
        }
    }
    // Include verified standby downloads, but never turn an old standby
    // match into permission to fetch the URL again.
    pub(crate) fn cached(&self, name: &str) -> Vec<Clip> {
        self.cache
            .lock()
            .unwrap()
            .iter()
            .filter(|((owner, _), _)| owner == name)
            .filter_map(|(_, job)| job.slot.lock().unwrap().result.clone().flatten())
            .collect()
    }
    // A fresh read must not join a job from the interval when this URL
    // belonged to another position. Keep known copies and independent rescues.
    pub(crate) fn restore_link(&self, name: &str, url: &str, known: impl Fn(&Clip) -> bool) {
        self.cache.lock().unwrap().retain(|(owner, key), job| {
            if owner != name {
                return true;
            }
            match &job.slot.lock().unwrap().result {
                Some(Some(clip)) => clip.url != url || known(clip),
                _ => key != url,
            }
        });
    }
    pub(crate) fn evict(&self, name: &str) {
        self.cache
            .lock()
            .unwrap()
            .retain(|(owner, _), _| owner != name);
    }
    #[cfg(feature = "desktop")]
    pub(crate) fn completed(&self) -> HashMap<Key, Clip> {
        // Preserve primary-to-rescue aliases. No subscriptions, network reads
        // or waits for prefetch jobs that are still in flight.
        self.cache
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(key, job)| {
                let slot = job.slot.lock().unwrap();
                Some((key.clone(), slot.result.as_ref()?.as_ref()?.clone()))
            })
            .collect()
    }
    #[cfg(feature = "desktop")]
    pub(crate) fn seed(&mut self, key: Key, clip: Clip) {
        let job = Job {
            stop: Arc::default(),
            slot: Arc::new(Mutex::new(Slot {
                result: Some(Some(clip)),
                ..Default::default()
            })),
        };
        self.cache.get_mut().unwrap().insert(key, Arc::new(job));
    }
    fn get(&self, key: &Key, expired: Option<&AtomicBool>) -> Arc<Job> {
        let mut jobs = self.cache.lock().unwrap();
        // A delayed retry may start after a URL expired. Finish the old
        // request privately without reading or repopulating the new cache.
        let shared = !expired.is_some_and(|e| e.load(Ordering::Relaxed));
        if shared
            && let Some(job) = jobs.get(key)
            && !matches!(job.slot.lock().unwrap().result, Some(None))
        {
            return job.clone();
        }
        let slot = Arc::new(Mutex::new(Slot::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let job = Arc::new(Job {
            slot: slot.clone(),
            stop: stop.clone(),
        });
        if shared {
            jobs.insert(key.clone(), job.clone());
        }
        let url = key.1.clone();
        let loader = self.loader.clone();
        let bytes = self.transferred.clone();
        thread::spawn(move || {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let began = Instant::now();
            let result = loader
                .read(&url, &stop, None)
                .ok()
                .and_then(|raw| {
                    bytes.fetch_add(raw.len() as u64, Ordering::Relaxed);
                    media::transport_stream(raw)
                        .inspect_err(|_| {
                            diagnostics::report("Unsupported or invalid segment", &url)
                        })
                        .ok()
                })
                .map(|bytes| Clip {
                    url,
                    bytes: bytes.into(),
                    elapsed: began.elapsed().as_secs_f64(),
                });
            Job::finish(&slot, result);
        });
        job
    }
    pub fn prefetch(&self, url: &str) {
        self.prefetch_for("", url);
    }
    pub(crate) fn prefetch_for(&self, name: &str, url: &str) {
        self.get(&(name.into(), url.into()), None);
    }
    pub fn fetch(
        &self,
        url: &str,
        backup: Option<(&str, Duration)>,
        timeout: Duration,
    ) -> Result<Clip> {
        self.fetch_for("", None, url, backup, timeout, Ok)
    }
    pub(crate) fn fetch_clip(&self, name: &str, url: &str, timeout: Duration) -> Result<Clip> {
        self.fetch_for(name, None, url, None, timeout, Ok)
    }
    pub(crate) fn fetch_for<T>(
        &self,
        name: &str,
        expired: Option<&AtomicBool>,
        url: &str,
        backup: Option<(&str, Duration)>,
        timeout: Duration,
        validate: impl Fn(Clip) -> Result<T>,
    ) -> Result<T> {
        let start = Instant::now();
        let remaining = || timeout.saturating_sub(start.elapsed());
        let (tx, rx) = mpsc::channel();
        let primary = (name.to_owned(), url.to_owned());
        let first = self.get(&primary, expired);
        first.subscribe(&tx, false);
        let alt = backup.filter(|(other, _)| *other != url);
        let wait = alt
            .map_or(timeout, |(_, delay)| delay.min(timeout))
            .saturating_sub(start.elapsed());
        let response = rx.recv_timeout(wait);
        // A successful download from a recycled URL may be the wrong
        // footage. Validate before it can win or cancel a usable mirror.
        let primary_done = response.is_ok();
        if let Ok((_, Some(clip))) = response
            && let Ok(clip) = validate(clip)
        {
            return Ok(clip);
        }
        let Some((other, _)) = alt.filter(|_| !remaining().is_zero()) else {
            self.forget(&primary, &first);
            bail!("segment unavailable")
        };
        let alternate = (name.to_owned(), other.to_owned());
        let second = self.get(&alternate, expired);
        second.subscribe(&tx, true);
        let pending = if primary_done { 1 } else { 2 };
        for _ in 0..pending {
            match rx.recv_timeout(remaining()) {
                Ok((from_backup, Some(clip))) => {
                    let Ok(clip) = validate(clip) else { continue };
                    let mut cache = self.cache.lock().unwrap();
                    if from_backup {
                        // A subsequent demand for the primary reuses the validated rescue.
                        if cache.get(&primary).is_some_and(|j| Arc::ptr_eq(j, &first)) {
                            cache.insert(primary, second.clone());
                        }
                    } else if cache
                        .get(&alternate)
                        .is_some_and(|j| Arc::ptr_eq(j, &second))
                    {
                        cache.remove(&alternate);
                    }
                    return Ok(clip);
                }
                Ok((_, None)) => continue,
                Err(_) => break,
            }
        }
        self.forget(&primary, &first);
        self.forget(&alternate, &second);
        bail!("segment missed the playback deadline")
    }
    fn forget(&self, key: &Key, job: &Arc<Job>) {
        let mut cache = self.cache.lock().unwrap();
        if cache.get(key).is_some_and(|j| Arc::ptr_eq(j, job)) {
            cache.remove(key);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "desktop")]
    #[test]
    fn whole_media_reads_reject_partial_and_truncated_responses() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/clip.ts", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            for (status, length) in [
                ("206 Partial Content\r\nContent-Range: bytes 0-187/376", 188),
                ("200 OK", 376),
                ("200 OK", 188),
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                for line in BufReader::new(&socket).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n"
                )
                .unwrap();
                let _ = socket.write_all(&[0x47; 188]);
            }
        });
        let http = Http::new().unwrap();
        assert!(http.playlist(&url).is_err());
        assert!(http.playlist(&url).is_err());
        assert_eq!(http.playlist(&url).unwrap(), [0x47; 188]);
        worker.join().unwrap();
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn forbidden_media_is_reported_without_the_playlist_url() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/index.m3u8?private=media", server.server_addr());
        let worker = thread::spawn(move || {
            let request = server.recv_timeout(SOCKET_TIMEOUT).unwrap().unwrap();
            request.respond(tiny_http::Response::empty(403)).unwrap();
        });
        assert!(Http::new().unwrap().playlist(&url).is_err());
        worker.join().unwrap();
        let issues = diagnostics::snapshot();
        assert!(issues.as_array().unwrap().iter().any(|issue| {
            // Only DNS names survive diagnostic redaction.
            issue["reason"] == "Media request forbidden" && issue["host"] == ""
        }));
        assert!(!issues.to_string().contains("private=media"));
    }

    struct Mock(AtomicU64, mpsc::Sender<&'static str>);
    impl Loader for Mock {
        fn read(&self, url: &str, stop: &AtomicBool, _: Option<usize>) -> Result<Vec<u8>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            if url == "bad" {
                bail!("failed")
            }
            if url == "slow" {
                let _ = self.1.send("started");
                while !stop.load(Ordering::Relaxed) {
                    thread::yield_now();
                }
                let _ = self.1.send("cancelled");
                bail!("stopped")
            }
            Ok(vec![0x47; 188])
        }
    }
    #[test]
    fn speculative_download_is_shared_and_rescue_is_cached() {
        let (tx, rx) = mpsc::channel();
        let mock = Arc::new(Mock(AtomicU64::default(), tx));
        let buffer = Buffer::new(mock.clone());
        buffer.prefetch("slow");
        assert_eq!(rx.recv_timeout(SOCKET_TIMEOUT).unwrap(), "started");
        let clip = buffer
            .fetch("slow", Some(("other", Duration::ZERO)), SOCKET_TIMEOUT)
            .unwrap();
        assert_eq!(clip.url, "other");
        assert_eq!(rx.recv_timeout(SOCKET_TIMEOUT).unwrap(), "cancelled");
        let reused = buffer.fetch("slow", None, SOCKET_TIMEOUT).unwrap();
        assert_eq!(reused.bytes.as_ptr(), clip.bytes.as_ptr());
        assert_eq!(mock.0.load(Ordering::Relaxed), 2);
        // "slow" aliases "other". It can itself win another rescue.
        buffer
            .fetch("bad", Some(("slow", Duration::ZERO)), SOCKET_TIMEOUT)
            .unwrap();
        for alias in ["bad", "slow"] {
            let reused = buffer.fetch(alias, None, SOCKET_TIMEOUT).unwrap();
            assert_eq!(reused.bytes.as_ptr(), clip.bytes.as_ptr());
        }
    }
    #[test]
    fn rejected_footage_does_not_cancel_the_usable_mirror() {
        let buffer = Buffer::new(Arc::new(Mock(AtomicU64::default(), mpsc::channel().0)));
        for delay in [Duration::ZERO, SOCKET_TIMEOUT] {
            let valid = |clip: Clip| {
                anyhow::ensure!(clip.url == "original", "reassigned");
                Ok(clip)
            };
            buffer.retain(&[]);
            let result = buffer.fetch_for(
                "clip",
                None,
                "recycled",
                Some(("original", delay)),
                SOCKET_TIMEOUT,
                valid,
            );
            assert_eq!(result.unwrap().url, "original");
        }
    }

    #[test]
    fn failed_first_request_skips_hedge_delay() {
        let buffer = Buffer::new(Arc::new(Mock(AtomicU64::default(), mpsc::channel().0)));
        assert!(
            buffer
                .fetch("bad", Some(("good", SOCKET_TIMEOUT)), SOCKET_TIMEOUT)
                .is_ok()
        );
    }
}
