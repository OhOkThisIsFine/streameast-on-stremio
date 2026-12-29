//! Private, in-memory transfer between compatible playback workers. The caller
//! quiesces public media requests. Background work stays in the old process.
use super::*;
use anyhow::ensure;
use serde::{Deserialize, Serialize};
use std::time::SystemTime;

// Older workers cannot preserve local numbering and the delivery clock
// on rollback. Keep new sessions on their current worker in that case.
const URL_CACHE: u32 = 2;
const SCOPED_CACHE: u32 = 3;

// Instant has no portable process representation. Wall time is only used in
// transit so time spent copying the checkpoint still consumes playback runway.
pub(super) mod clock {
    use super::*;

    pub(super) fn export(t: Instant) -> Option<SystemTime> {
        let now = Instant::now();
        let wall = SystemTime::now();
        if t >= now {
            wall.checked_add(t - now)
        } else {
            wall.checked_sub(now - t)
        }
    }

    pub(super) fn import(t: SystemTime) -> Option<Instant> {
        let now = Instant::now();
        match t.duration_since(SystemTime::now()) {
            Ok(ahead) => now.checked_add(ahead),
            Err(age) => now.checked_sub(age.duration()),
        }
    }

    pub(crate) fn serialize<S: serde::Serializer>(
        t: &Option<Instant>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        t.map(|value| export(value).ok_or_else(|| serde::ser::Error::custom("invalid clock")))
            .transpose()?
            .serialize(s)
    }

    pub(crate) fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Instant>, D::Error> {
        Option::<SystemTime>::deserialize(d)?
            .map(|value| import(value).ok_or_else(|| serde::de::Error::custom("invalid clock")))
            .transpose()
    }
}

#[derive(Serialize, Deserialize)]
struct SavedClip {
    url: String,
    elapsed: f64,
    blob: usize,
}

// Metadata is one JSON line. Shared media bytes (including edited and rescued
// clips) appear exactly once as binary blobs after it.
#[derive(Serialize, Deserialize)]
struct Snapshot<T> {
    schema: u32,
    state: T,
    backups: Vec<VecDeque<provider::Backup>>,
    transferred: u64,
    retired: HashMap<String, (String, SystemTime)>,
    cache: HashMap<String, SavedClip>,
    edits: HashMap<String, SavedClip>,
    last_media: Option<usize>,
    sizes: Vec<usize>,
}

#[derive(Default)]
struct Blobs(Vec<Bytes>);

impl Blobs {
    fn push(&mut self, bytes: &Bytes) -> usize {
        if let Some(index) = self
            .0
            .iter()
            .position(|b| b.len() == bytes.len() && b.as_ptr() == bytes.as_ptr())
        {
            return index;
        }
        self.0.push(bytes.clone());
        self.0.len() - 1
    }

    fn save(&mut self, c: &Clip) -> SavedClip {
        SavedClip {
            url: c.url.clone(),
            elapsed: c.elapsed,
            blob: self.push(&c.bytes),
        }
    }

    fn get(&self, index: usize) -> Result<Bytes> {
        self.0.get(index).cloned().context("missing media blob")
    }

    fn clip(&self, saved: SavedClip) -> Result<Clip> {
        Ok(Clip {
            url: saved.url,
            elapsed: saved.elapsed,
            bytes: self.get(saved.blob)?,
        })
    }
}

// Keep the original URL-only checkpoint key when it identifies one clip.
// In other cases the local name disambiguates repeated URLs and rescues.
// Neither a validated media URL nor a local filename contains a newline.
impl State {
    // A URL-only snapshot cannot tell whether a retired clip shared a
    // still-live address from the start or lost it to a later position.
    fn shared_retired_links(&self) -> HashMap<String, HashSet<String>> {
        let mut shared = HashMap::new();
        if self.retired.is_empty() {
            return shared;
        }
        let copies = |name, url| {
            std::iter::once(url).chain(self.fallback_links.get(name).into_iter().flatten())
        };
        let current: HashSet<_> = self
            .view
            .iter()
            .flat_map(|v| &v.links)
            .flat_map(|(name, url)| copies(name, url))
            .collect();
        for (name, (url, _)) in &self.retired {
            for link in copies(name, url).filter(|link| current.contains(link)) {
                shared.entry(name.clone()).or_default().insert(link.clone());
            }
        }
        shared
    }

    fn cache_owner<'a>(&'a self, url: &'a str) -> Option<&'a str> {
        let mut names = self.cache_owners(url);
        let first = names.next()?;
        names.all(|name| name == first).then_some(first)
    }
}

impl Engine {
    pub(crate) fn checkpoint(&self) -> Result<Vec<u8>> {
        let reload = self
            .reload
            .try_lock()
            .map_err(|_| anyhow::anyhow!("reload in use"))?;
        let state = self.state.lock().unwrap();
        drop(reload);
        let mut blobs = Blobs::default();
        let mut schema = if state.prior_links.is_empty()
            && state.reassigned.is_empty()
            && state.shared_retired_links().is_empty()
        {
            URL_CACHE
        } else {
            SCOPED_CACHE
        };
        let cache = self
            .buffer
            .completed()
            .into_iter()
            .map(|((name, url), clip)| {
                let key = if !state.reassigned.contains_key(&name)
                    && state.cache_owner(&url) == Some(&name)
                {
                    url
                } else {
                    // A URL-only worker must decline this transfer rather than
                    // fetch the current contents of a past clip's URL.
                    schema = SCOPED_CACHE;
                    format!("{name}\n{url}")
                };
                (key, blobs.save(&clip))
            })
            .collect();
        let snapshot = Snapshot {
            schema,
            state: &*state,
            backups: state.peers.iter().map(|p| p.backups.clone()).collect(),
            retired: state
                .retired
                .iter()
                .map(|(name, (url, end))| {
                    let end = clock::export(*end).context("invalid retirement clock")?;
                    Ok((name.clone(), (url.clone(), end)))
                })
                .collect::<Result<_>>()?,
            cache,
            // Each job credits bytes before publishing its clip under the slot lock.
            // Read after taking that snapshot so all restored clips are counted.
            transferred: self.buffer.transferred.load(Ordering::Relaxed),
            edits: state
                .edits
                .iter()
                .map(|(name, clip)| (name.clone(), blobs.save(clip)))
                .collect(),
            last_media: state.last_media.as_ref().map(|b| blobs.push(b)),
            sizes: blobs.0.iter().map(Bytes::len).collect(),
        };
        let mut packet = serde_json::to_vec(&snapshot)?;
        drop(state);
        packet.reserve(1 + blobs.0.iter().map(Bytes::len).sum::<usize>());
        packet.push(b'\n');
        for bytes in blobs.0 {
            packet.extend_from_slice(&bytes);
        }
        Ok(packet)
    }

    pub(crate) fn restore(data: &[u8], loader: Arc<dyn Loader>) -> Result<Arc<Self>> {
        let line = data
            .iter()
            .position(|&b| b == b'\n')
            .context("missing checkpoint header")?;
        let snapshot: Snapshot<State> = serde_json::from_slice(&data[..line])?;
        ensure!(
            matches!(snapshot.schema, 1 | URL_CACHE | SCOPED_CACHE),
            "incompatible playback checkpoint"
        );
        let mut state = snapshot.state;
        ensure!(
            snapshot.backups.len() == state.peers.len(),
            "missing mirror state"
        );
        for (peer, backups) in state.peers.iter_mut().zip(snapshot.backups) {
            peer.backups = backups;
        }
        for index in [state.active, state.preferred].into_iter().flatten() {
            ensure!(index < state.peers.len(), "invalid feed index");
        }
        for view in state
            .view
            .iter()
            .chain(state.peers.iter().filter_map(|p| p.raw.as_ref()))
        {
            // Older unnumbered playlists could share one link across
            // multiple positions. The original worker can still serve them.
            let mut names = HashSet::new();
            ensure!(
                !view.window.segments.is_empty()
                    && view
                        .window
                        .segments
                        .iter()
                        .all(|s| names.insert(&s.name) && view.links.contains_key(&s.name)),
                "invalid saved playlist"
            );
        }

        let mut blobs = Blobs::default();
        let mut tail = &data[line + 1..];
        for size in snapshot.sizes {
            let (bytes, rest) = tail
                .split_at_checked(size)
                .context("truncated media blob")?;
            blobs.0.push(Bytes::copy_from_slice(bytes));
            tail = rest;
        }
        ensure!(tail.is_empty(), "unexpected checkpoint data");
        let mut buffer = Buffer::new(loader);
        buffer
            .transferred
            .store(snapshot.transferred, Ordering::Relaxed);
        for (name, clip) in snapshot.edits {
            state.edits.insert(name, blobs.clip(clip)?);
        }
        state.last_media = snapshot.last_media.map(|i| blobs.get(i)).transpose()?;
        for (name, (url, wall)) in snapshot.retired {
            let end = clock::import(wall).context("invalid retirement clock")?;
            state.retired.insert(name, (url, end));
        }
        for (key, clip) in snapshot.cache {
            let (name, url) = if let Some(pair) = key.split_once('\n') {
                pair
            } else if let Some(name) = state.cache_owner(&key) {
                (name, key.as_str())
            } else {
                // Unreferenced prefetches can be dropped. Leave ambiguous
                // playback with its original worker instead of guessing.
                ensure!(
                    state.cache_owners(&key).next().is_none(),
                    "ambiguous cached segment"
                );
                continue;
            };
            buffer.seed((name.into(), url.into()), blobs.clip(clip)?);
        }
        // New snapshots record actual reuse, including an intentionally
        // empty set. Infer it only for workers without that history.
        if snapshot.schema != SCOPED_CACHE {
            state.reassigned = state.shared_retired_links();
        }
        state.legacy_standby_links.clear();
        // An in-flight comparison belongs to the old process. Reserve its
        // maximum transfer exactly once since we cannot see its final byte count.
        state.counters.sampled = state.counters.sampled.saturating_add(state.sample_reserved);
        state.sample_reserved = 0;
        state.probing = false;
        let engine = Arc::new(Self {
            state: Mutex::new(state),
            reload: Mutex::new(()),
            aligning: Arc::default(),
            buffer,
        });
        // Starting the replacement may itself have consumed the idle window.
        engine.expire();
        Ok(engine)
    }
}
