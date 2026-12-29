//! Demand-driven Auto playback. One engine owns one game's local sequence.
//! Network waits never hold the session state lock.
#[cfg(feature = "desktop")]
mod checkpoint;
mod refresh;
#[cfg(test)]
mod tests;
use crate::{
    alignment::{self, Evidence, Match, Position},
    buffer::{Buffer, Clip, Loader, SampleSize},
    catalog::SOCKET_TIMEOUT,
    handoff::Switch,
    media,
    provider::{self, Broadcast},
    splice,
    timeline::{Segment, Window},
    timing,
    view::{Loaded, View, adjacent, interval, remember_link},
};
use anyhow::{Context, Result, bail};
use bytes::Bytes;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

enum Mirror {
    New(provider::Backup),
    Known(provider::PlaylistUrl),
}

impl Mirror {
    fn load(
        self,
        loader: &dyn Loader,
        index: usize,
    ) -> Option<(Option<provider::Backup>, provider::PlaylistUrl, Loaded)> {
        let (backup, url) = match self {
            Self::New(b) => {
                let url = loader.resolve(&b)?;
                (Some(b), url)
            }
            Self::Known(url) => (None, url),
        };
        let loaded = Loaded::load(loader, &url, index).ok()?;
        Some((backup, url, loaded))
    }
}

#[derive(Clone, Default)]
#[cfg_attr(feature = "desktop", derive(serde::Serialize, serde::Deserialize))]
struct Peer {
    url: provider::PlaylistUrl,
    // Kept in a separate array in the 2.1.0 checkpoint format.
    #[cfg_attr(feature = "desktop", serde(skip))]
    backups: VecDeque<provider::Backup>,
    #[cfg_attr(feature = "desktop", serde(default))]
    previous: Vec<provider::PlaylistUrl>,
    raw: Option<View>,
    evidence: Option<Evidence>,
    #[cfg_attr(feature = "desktop", serde(with = "checkpoint::clock"))]
    advanced: Option<Instant>,
    #[cfg_attr(feature = "desktop", serde(with = "checkpoint::clock"))]
    checked: Option<Instant>,
    #[cfg_attr(feature = "desktop", serde(with = "checkpoint::clock"))]
    sampled: Option<Instant>,
    expected: u64,
    latency: f64,
    transfer: f64,
    failures: u64,
    departed: Option<u64>,
}
impl Peer {
    // The player-facing page can hide ENDLIST while its tail plays out.
    fn ended(&self) -> bool {
        self.raw.as_ref().is_some_and(|view| !view.window.live)
    }

    fn prepare(&self, next: &mut View) -> bool {
        self.raw.as_ref().is_none_or(|old| next.reload(old))
    }

    fn prepare_mirror(&self, next: &mut View) -> bool {
        self.raw.as_ref().is_none_or(|old| next.stabilize(old))
    }

    fn has_mirrors(&self) -> bool {
        !self.backups.is_empty() || !self.previous.is_empty()
    }

    #[cfg(feature = "desktop")]
    fn knows(&self, url: &provider::PlaylistUrl) -> bool {
        self.url == *url || self.previous.contains(url)
    }

    fn mirrors(&self) -> impl Iterator<Item = Mirror> + use<> {
        self.backups
            .clone()
            .into_iter()
            .map(Mirror::New)
            .chain(self.previous.clone().into_iter().rev().map(Mirror::Known))
    }

    fn switch_to(
        &mut self,
        backup: Option<provider::Backup>,
        url: provider::PlaylistUrl,
        loaded: Loaded,
    ) {
        if let Some(backup) = backup {
            self.backups.retain(|b| b != &backup);
        }
        // A failed playlist or clip can recover before the next request.
        let previous = std::mem::replace(&mut self.url, url);
        if previous != self.url {
            self.previous.retain(|old| old != &self.url);
            self.previous.push(previous);
        }
        self.commit(loaded);
    }

    fn new(source: Broadcast) -> Self {
        Self {
            url: source.url,
            backups: source.backups.into(),
            ..Self::default()
        }
    }

    fn update(&mut self, mut loaded: Loaded) -> bool {
        if !self.prepare(&mut loaded.view) {
            return false;
        }
        self.commit(loaded);
        true
    }
    fn commit(&mut self, loaded: Loaded) {
        // A relinked sequence is still the same footage. Forgetting its
        // alignment would let a stalled standby replay the last delivery.
        let next = &loaded.view;
        if let Some(old) = &self.raw
            && (old.edge().discontinuity != next.edge().discontinuity
                || !next
                    .window
                    .segments
                    .iter()
                    .any(|clip| same_position(clip, old.edge())))
        {
            self.evidence = None;
        }
        let now = Instant::now();
        if self
            .raw
            .as_ref()
            .is_none_or(|old| old.edge_number() != next.edge_number())
        {
            self.advanced = Some(now);
            self.failures = 0;
        }
        self.checked = Some(now);
        self.latency = loaded.elapsed;
        self.raw = Some(loaded.view);
    }
    fn age(&self) -> f64 {
        self.advanced.map_or(0.0, |t| t.elapsed().as_secs_f64())
    }
    fn healthy(&self) -> bool {
        self.failures == 0
            && self
                .raw
                .as_ref()
                .is_some_and(|v| v.window.live && self.age() < v.window.duration())
    }
    fn verified(&self) -> bool {
        self.evidence.as_ref().is_some_and(Evidence::verified)
    }
    fn matching_clip(&self, main: &View, clip: &Segment, mode: Match) -> Option<&Segment> {
        self.evidence.as_ref()?.locate_in(
            &main.window.segments,
            clip,
            &self.raw.as_ref()?.window,
            mode,
        )
    }
    fn comparison_clip(&self, main: &View, clip: &Segment) -> Option<(&Segment, &str)> {
        let other = self.raw.as_ref()?;
        let sample = self.matching_clip(main, clip, Match::Clip).or_else(|| {
            alignment::sample_point(&main.window, clip, &other.window, main.held_back)
        })?;
        Some((sample, &other.links[&sample.name]))
    }
    fn headroom(&self) -> f64 {
        self.raw.as_ref().map_or(f64::NEG_INFINITY, |v| {
            v.window.duration() - 3.0 * v.window.target - self.latency
        })
    }
}

#[derive(Default)]
#[cfg_attr(feature = "desktop", derive(serde::Serialize, serde::Deserialize))]
struct Counters {
    #[cfg_attr(feature = "desktop", serde(default))]
    refresh: refresh::Stats,
    startup: u64,
    rejected: u64,
    standby: u64,
    delivered: u64,
    sampled: u64,
    missed: u64,
    errors: u64,
    rollbacks: u64,
    stalls: u64,
    deferred: u64,
    repeats: u64,
    rescues: u64,
    seamless: u64,
    emergency: u64,
    resets: u64,
    longest: f64,
    gap: Option<f64>,
    shortfall: Option<f64>,
    cause: Option<String>,
    #[cfg_attr(feature = "desktop", serde(with = "checkpoint::clock"))]
    switched_at: Option<Instant>,
    switched_from: Option<usize>,
    tail_seconds: Option<f64>,
    overlap_trims: u64,
    last_trim: Option<f64>,
    alignment: Option<String>,
}
// Pending GETs and HEADs outlive pruning. Capture the comparison at
// expiry, since both the first GET and URL reuse can occur during a read.
#[derive(Default)]
struct ReadLifetime {
    expired: AtomicBool,
    expected: Mutex<HashSet<[u8; 32]>>,
}

// A recovery checks a candidate before selecting it and again before
// delivery. The binding can change between checks, but the bytes cannot.
struct HashedClip {
    clip: Clip,
    digest: [u8; 32],
}

struct ReadRequest {
    lifetime: Arc<ReadLifetime>,
    generation: u64,
}

struct LateLink {
    lifetime: Weak<ReadLifetime>,
    url: String,
    since: u64,
}

// Track the URLs the requests actually started with. A signature refresh
// can replace a link in the playlist while its old download is still valid.
#[derive(Default)]
struct PendingReads {
    lifetime: Arc<ReadLifetime>,
    // First generation allowed to use each URL without a byte match.
    urls: HashMap<String, u64>,
    generation: u64,
}

impl PendingReads {
    // A return interrupts only older requests for that URL. Other copies
    // still belong to the live position and can add new delivery proofs.
    fn restore_link(&mut self, url: &str) {
        if let Some(since) = self.urls.get_mut(url) {
            self.generation += 1;
            *since = self.generation;
        }
    }

    fn retire(
        self,
        late_reads: &mut Vec<LateLink>,
        served: Option<HashSet<[u8; 32]>>,
        reassigned: Option<&HashSet<String>>,
    ) {
        if let Some(digests) = served {
            *self.lifetime.expected.lock().unwrap() = digests;
        }
        late_reads.extend(
            self.urls
                .into_iter()
                .filter(|(url, _)| !reassigned.is_some_and(|set| set.contains(url)))
                .map(|(url, since)| LateLink {
                    url,
                    since,
                    lifetime: Arc::downgrade(&self.lifetime),
                }),
        );
        self.lifetime.expired.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
#[cfg_attr(feature = "desktop", derive(serde::Serialize, serde::Deserialize))]
struct State {
    peers: Vec<Peer>,
    #[cfg_attr(feature = "desktop", serde(skip))]
    provisional: bool,
    active: Option<usize>,
    view: Option<View>,
    splice: Option<Switch>,
    counters: Counters,
    #[cfg_attr(feature = "desktop", serde(skip))]
    retired: HashMap<String, (String, Instant)>,
    // A refreshed signature is no longer a download candidate, but an
    // older mirror might still offer it after a later playlist reuses it.
    #[cfg_attr(feature = "desktop", serde(default))]
    prior_links: HashMap<String, HashSet<String>>,
    // Local names joined by full, untrimmed feed matches. Only completed
    // downloads of the same URL can be shared across these names.
    #[cfg_attr(feature = "desktop", serde(default))]
    matched_clips: HashMap<String, String>,
    // Keep track of exactly which copies were reassigned. An unaffected
    // mirror can still supply an uncached first read of a retired link.
    #[cfg_attr(feature = "desktop", serde(default))]
    reassigned: HashMap<String, HashSet<String>>,
    // Proofs of deliveries and copies cached before a URL changed hands.
    // Compare the raw bytes before retiming, even after cache eviction.
    #[cfg_attr(feature = "desktop", serde(default))]
    served: HashMap<String, HashSet<[u8; 32]>>,
    // A GET can acquire new timing while the download is in flight.
    #[cfg_attr(feature = "desktop", serde(skip))]
    readers: HashMap<String, usize>,
    // GET and HEAD retries share the lifetime of their advertised clip, not
    // the lifetime of unrelated downloads. A restored worker has no readers.
    #[cfg_attr(feature = "desktop", serde(skip))]
    pending_reads: HashMap<String, PendingReads>,
    // Still-valid copies for requests that outlive their advertised clip.
    // Remove a URL on reuse without invalidating independent mirrors.
    #[cfg_attr(feature = "desktop", serde(skip))]
    late_reads: Vec<LateLink>,
    #[cfg_attr(feature = "desktop", serde(default))]
    fallback_links: HashMap<String, Vec<String>>,
    // Read only during migration from URL-only caches. These are not mirrors:
    // another broadcast must still match current evidence to be used.
    #[cfg(feature = "desktop")]
    #[serde(default, rename = "standby_links", skip_serializing)]
    legacy_standby_links: HashMap<String, Vec<String>>,
    availability: HashMap<String, Duration>,
    shifts: HashMap<String, i64>,
    // Keep the output time for pending GETs and delivered positions alike.
    // A replacement link can have a different raw timestamp and need a new shift.
    #[cfg_attr(feature = "desktop", serde(default))]
    pending_pts: HashMap<String, i64>,
    // A switch can offer the same positions on an independent clock.
    // Only retired positions need a tag; the live timeline is untagged.
    #[cfg_attr(feature = "desktop", serde(default))]
    retired_timeline: HashMap<String, u64>,
    // Only a replacement link has to agree exactly with another URL for
    // the same clip. Ordinary duration estimates can be rounded.
    #[cfg_attr(feature = "desktop", serde(default))]
    relinked: HashSet<String>,
    // A replacement can be the only clip with a different transport clock.
    #[cfg_attr(feature = "desktop", serde(default))]
    before_relink: Option<i64>,
    // A delayed GET should use the same clock after a playlist slide.
    #[cfg_attr(feature = "desktop", serde(default))]
    estimates: HashMap<String, Estimate>,
    // Before the first video timestamp, older URLs have only a position
    // relative to the beginning of the current playlist.
    #[cfg_attr(feature = "desktop", serde(default))]
    startup_offsets: HashMap<String, i64>,
    #[cfg_attr(feature = "desktop", serde(skip))]
    edits: HashMap<String, Clip>,
    #[cfg_attr(feature = "desktop", serde(skip))]
    last_media: Option<Bytes>,
    used: HashSet<String>,
    last: String,
    // A lower bound can veto a replay, never prove a seamless substitution.
    #[cfg_attr(feature = "desktop", serde(default))]
    delivered_until: Option<f64>,
    #[cfg_attr(feature = "desktop", serde(default))]
    predecessor: Option<Segment>,
    #[cfg_attr(feature = "desktop", serde(with = "checkpoint::clock"))]
    last_delivery: Option<Instant>,
    #[cfg_attr(feature = "desktop", serde(with = "checkpoint::clock"))]
    last_access: Option<Instant>,
    #[cfg_attr(feature = "desktop", serde(with = "checkpoint::clock"))]
    play_until: Option<Instant>,
    next_pts: Option<i64>,
    shift: i64,
    awaiting_cut: bool,
    // Older worker checkpoints only carry the pending flag.
    pending: bool,
    #[cfg_attr(feature = "desktop", serde(default))]
    failed_segments: HashSet<String>,
    probing: bool,
    sample_reserved: u64,
    preferred: Option<usize>,
    generation: u64,
}

#[derive(Clone, Copy)]
#[cfg_attr(feature = "desktop", derive(serde::Serialize, serde::Deserialize))]
struct Span {
    rounding: i64,
    shortest: i64,
}

impl Span {
    const EMPTY: Self = Self {
        rounding: 0,
        shortest: i64::MAX,
    };

    // Each integer EXTINF can round by half a second (RFC 8216 §4.3.2.1).
    // The errors add up over skipped clips, but losing a whole clip is a
    // reset even when it is shorter than the accumulated rounding error.
    fn plus(self, duration: i64) -> Self {
        Self {
            rounding: self.rounding + timing::HZ / 2,
            shortest: self.shortest.min(duration),
        }
    }

    fn through(self, item: &Segment) -> Self {
        self.plus(duration_ticks(item))
    }

    // A reset may be on either side of a delayed clip. Prefer the measured
    // clock that best fits the expected position before adjusting timestamps.
    fn matching_shift(
        self,
        expected: i64,
        raw: i64,
        current: i64,
        alternate: Option<(i64, Self)>,
    ) -> Option<i64> {
        std::iter::once((current, self))
            .chain(alternate)
            .filter_map(|(shift, span)| {
                let error = delta(expected, raw + shift).abs();
                (error <= span.rounding && error < span.shortest).then_some((error, shift))
            })
            .min_by_key(|&(error, _)| error)
            .map(|(_, shift)| shift)
    }
}

#[cfg_attr(feature = "desktop", derive(serde::Serialize, serde::Deserialize))]
struct Estimate {
    #[cfg_attr(feature = "desktop", serde(default))]
    period: u64,
    // After a cut the position is known before this period's first GET.
    shift: Option<i64>,
    // An unmarked reset can put this clip on either clock. Each shift
    // has its own rounding allowance from the response that measured it.
    original: Option<(i64, Span)>,
    // A replacement can supply its correction on replay, after a slide.
    #[cfg_attr(feature = "desktop", serde(default))]
    pending_replacement: Option<String>,
    // A slide can remove this clip before its next neighbour is measured.
    #[cfg_attr(feature = "desktop", serde(default))]
    waiting: bool,
    duration: i64,
    span: Span,
}

struct Boundary {
    offset: i64,
    shift: Option<i64>,
}

impl Estimate {
    fn between_resets(&self, shift: i64) -> bool {
        self.shift != Some(shift) && self.original.is_some_and(|(old, _)| old != shift)
    }

    // Keep the clock and its rounding distance from the opposite end.
    fn replace_shift(&mut self, shift: i64, opposite: Option<i64>) {
        if !self.original.is_some_and(|(old, _)| opposite == Some(old)) {
            self.original = self.shift.map(|s| (s, self.span));
        }
        self.shift = Some(shift);
    }

    // Positions are relative to the response that established this clock.
    fn measure_spans(mut clips: Vec<(i64, &mut Self)>, mut backward: Span) {
        clips.sort_unstable_by_key(|&(pos, _)| pos);
        let split = clips.partition_point(|&(pos, _)| pos < 0);
        let mut forward = Span::EMPTY;
        for (_, e) in &mut clips[split..] {
            e.span = forward;
            forward = forward.plus(e.duration);
        }
        for (_, e) in clips[..split].iter_mut().rev() {
            backward = backward.plus(e.duration);
            e.span = backward;
        }
    }
}

enum MirrorRequest<'a> {
    Playlist,
    Continuation(&'a View),
    Clip(&'a Segment),
    Check(&'a Segment),
}

struct Plan {
    name: String,
    url: String,
    backup: Option<(String, Duration)>,
    earlier: Vec<String>,
    timeout: Duration,
}
impl Plan {
    fn urls(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.url)
            .chain(self.backup.iter().map(|(url, _)| url))
            .chain(&self.earlier)
    }

    fn fetch(
        &self,
        buffer: &Buffer,
        expired: Option<&AtomicBool>,
        validate: impl Fn(Clip) -> Result<Clip>,
    ) -> Result<Clip> {
        let started = Instant::now();
        let mut result = buffer.fetch_for(
            &self.name,
            expired,
            &self.url,
            self.backup.as_ref().map(|(url, t)| (url.as_str(), *t)),
            self.timeout,
            &validate,
        );
        // Older copies cost no traffic unless both preferred reads failed.
        // All attempts share the original playback deadline.
        for other in self.earlier.iter().rev() {
            let left = self.timeout.saturating_sub(started.elapsed());
            if result.is_ok() || left.is_zero() {
                break;
            }
            result = buffer.fetch_for(&self.name, expired, other, None, left, &validate);
        }
        result
    }
}

fn shifted(data: &Bytes, offset: i64) -> (Bytes, i64) {
    if offset == 0 {
        return (data.clone(), 0);
    }
    let mut output = data.to_vec();
    if timing::translate(&mut output, offset) {
        (output.into(), offset)
    } else {
        (data.clone(), 0)
    }
}
fn duration_ticks(segment: &Segment) -> i64 {
    (segment.duration * timing::HZ as f64).round() as i64
}

fn advance(pts: i64, segment: &Segment) -> i64 {
    (pts + (duration_ticks(segment) & timing::MASK)) & timing::MASK
}

fn rewind(pts: i64, segment: &Segment) -> i64 {
    (pts - duration_ticks(segment)) & timing::MASK
}

fn delta(expected: i64, raw: i64) -> i64 {
    let half = (timing::MASK + 1) / 2;
    ((expected - raw + half) & timing::MASK) - half
}

// A new host can give the same numbered position a different local link.
fn same_position(a: &Segment, b: &Segment) -> bool {
    a.name == b.name || a.sequence.is_some() && a.sequence == b.sequence && a.compatible_timing(b)
}

impl State {
    // An outage or an older response makes a standby unsafe for a cached
    // switch. Keep the last verified position so a retry cannot replay it.
    fn update_standby(&mut self, i: usize, result: Result<Loaded>) -> bool {
        let peer = &mut self.peers[i];
        if let Ok(loaded) = result {
            self.counters.standby += loaded.bytes;
            if peer.update(loaded) {
                return true;
            }
            self.counters.rollbacks += 1;
        }
        peer.failures += 1;
        peer.checked = Some(Instant::now());
        false
    }

    // Late reads add to the byte count without advancing playback. Only a
    // source change or a new current segment invalidates a successor check.
    fn cursor(&self) -> (u64, String) {
        (self.generation, self.last.clone())
    }

    fn last_played<'a>(&'a self, view: &'a View) -> Option<&'a Segment> {
        view.window.get(&self.last).or_else(|| {
            self.predecessor
                .as_ref()
                .filter(|item| item.name == self.last)
        })
    }

    fn upstream_view(&self) -> Option<&View> {
        self.active.and_then(|i| self.peers[i].raw.as_ref())
    }

    fn session_duration(&self) -> Option<f64> {
        // A cut can shorten the published page. An unplayable successor can
        // leave a longer page in the player's hands. Honor both lifetimes.
        self.upstream_view()
            .into_iter()
            .chain(&self.view)
            .map(|v| v.window.duration())
            .reduce(f64::max)
    }

    fn local_view(&mut self, raw: View) -> Result<View> {
        if let Some(mut switch) = self.splice.clone() {
            let view = raw.for_switch();
            let local = view.rewritten(switch.rewrite(&view.body)?)?;
            self.splice = Some(switch);
            Ok(local)
        } else if self.last.is_empty() {
            Ok(raw.startup())
        } else {
            Ok(raw)
        }
    }

    fn runway(&self) -> f64 {
        self.play_until.map_or(0.0, |t| {
            t.saturating_duration_since(Instant::now()).as_secs_f64()
        })
    }
    fn can_retry(&self, current: usize, target: f64, retry: Duration) -> bool {
        // Reserve the HLS half-target reload interval and the measured cost of
        // checking the current feed and acquiring an alternate segment.
        let primary = &self.peers[current];
        let replacement = self
            .peers
            .iter()
            .enumerate()
            .filter(|(idx, p)| *idx != current && p.healthy())
            .map(|(_, p)| p.latency + p.transfer.max(primary.transfer))
            .min_by(f64::total_cmp)
            .unwrap_or(primary.transfer);
        self.runway() > target / 2.0 + primary.latency + retry.as_secs_f64() + replacement
    }
    fn has_aligned_backup(&self, current: usize) -> bool {
        let Some(view) = &self.view else { return false };
        let last = self.last_played(view);
        let (next, mode) = next_live_clip(view, last, self.awaiting_cut);
        self.peers.iter().enumerate().any(|(i, p)| {
            if i == current || !p.healthy() {
                return false;
            }
            // A backup aligned right up to the last clip can still supply
            // its successor after one playlist refresh.
            p.matching_clip(view, &next, mode).is_some()
                || last
                    .and_then(|clip| p.matching_clip(view, clip, Match::Clip))
                    .zip(p.raw.as_ref())
                    .is_some_and(|(item, raw)| item == raw.edge())
        })
    }
    fn defer_error(&mut self, current: usize, target: f64, retry: Duration) -> bool {
        if self.peers.len() > 1
            && !self.pending
            && self.can_retry(current, target, retry)
            && !self.has_aligned_backup(current)
        {
            self.counters.deferred += 1;
            return true;
        }
        false
    }
    fn link_plan(
        &self,
        name: &str,
        url: &str,
        alternate: Option<&str>,
        delay: Duration,
        timeout: Duration,
    ) -> Plan {
        let mut earlier = self.fallback_links.get(name).cloned().unwrap_or_default();
        earlier.retain(|u| u != url && Some(u.as_str()) != alternate);
        let backup = alternate.map(str::to_owned).or_else(|| earlier.pop());
        Plan {
            name: name.into(),
            url: url.into(),
            backup: backup.map(|u| (u, delay)),
            earlier,
            timeout,
        }
    }

    fn plan(&self, segment: &Segment, url: &str, target: f64) -> Plan {
        let current = self.active.expect("published playlist");
        let primary = &self.peers[current];
        let alternate = self
            .peers
            .iter()
            .enumerate()
            .filter(|(i, p)| *i != current && p.healthy())
            .filter_map(|(i, p)| {
                let proof = p.evidence.as_ref()?;
                let view = p.raw.as_ref()?;
                let matched = p.matching_clip(self.view.as_ref()?, segment, Match::Clip)?;
                let other = &view.links[&matched.name];
                (other != url).then_some((i, p, proof, other))
            })
            .min_by(|a, b| {
                (Some(a.0) != self.preferred)
                    .cmp(&(Some(b.0) != self.preferred))
                    .then_with(|| a.1.transfer.total_cmp(&b.1.transfer))
            });
        if let Some((i, p, proof, other)) = alternate {
            let favor = self.preferred == Some(i)
                || primary.failures > 0
                || (primary.transfer >= segment.duration
                    && p.transfer < primary.transfer
                    && proof.bitrate < proof.primary_rate);
            let (url, backup, transfer) = if favor {
                (other.as_str(), url, primary.transfer)
            } else {
                (url, other.as_str(), p.transfer)
            };
            let mut delay = target / 2.0;
            if self.play_until.is_some() && p.transfer > 0.0 && primary.transfer > 0.0 {
                delay = delay.min(self.runway().min(target).min(segment.duration) - transfer);
            }
            return self.link_plan(
                &segment.name,
                url,
                Some(backup),
                interval(delay),
                interval(target),
            );
        }
        let standby = self
            .peers
            .iter()
            .enumerate()
            .any(|(i, p)| i != current && p.healthy());
        let budget = if standby && !self.last.is_empty() {
            target.min((target / 2.0).max(primary.transfer + primary.latency))
        } else {
            target
        };
        self.link_plan(
            &segment.name,
            url,
            None,
            interval(target / 2.0),
            interval(budget),
        )
    }
    fn through_cursor(&self, name: &str) -> Option<&[Segment]> {
        let segments = &self.view.as_ref()?.window.segments;
        let index = |key: &str| segments.iter().position(|segment| segment.name == key);
        let (first, last) = (index(name)?, index(&self.last)?);
        (first < last).then(|| &segments[first..=last])
    }

    fn passed(&self, name: &str) -> bool {
        self.used.contains(name) || self.through_cursor(name).is_some()
    }

    fn segment_failed(&mut self, i: usize, name: &str) {
        if !self.passed(name)
            && self
                .view
                .as_ref()
                .is_some_and(|view| view.links.contains_key(name))
        {
            self.pending = true;
            self.failed_segments.insert(name.into());
            self.counters.errors += 1;
            self.peers[i].failures += 1;
        }
    }

    fn clear_failures(&mut self) {
        self.pending = false;
        self.failed_segments.clear();
    }

    fn retain_failures(&mut self, keep: impl FnMut(&String) -> bool) {
        self.failed_segments.retain(keep);
        self.pending = !self.failed_segments.is_empty();
    }

    // A mirror may be the only working link for a position. Count a URL
    // shared with another position even if it is no longer the primary link.
    fn cache_owners<'a>(&'a self, url: &'a str) -> impl Iterator<Item = &'a str> {
        let alternatives = self.fallback_links.iter();
        #[cfg(feature = "desktop")]
        let alternatives = alternatives.chain(&self.legacy_standby_links);
        self.view
            .iter()
            .flat_map(|v| &v.links)
            .chain(self.retired.iter().map(|(name, (url, _))| (name, url)))
            .filter_map(move |(name, link)| (link == url).then_some(name.as_str()))
            .chain(alternatives.filter_map(move |(name, links)| {
                links
                    .iter()
                    .any(|link| link == url)
                    .then_some(name.as_str())
            }))
    }

    // Once a URL is reused, refetching it cannot recover the older bytes.
    fn retain_downloads(&self, buffer: &Buffer, keep: &[&str]) {
        buffer.retain_if(|name, url| {
            if self.reassigned.contains_key(name) || keep.contains(&url) {
                return true;
            }
            let mut names = self.cache_owners(url);
            let first = names.next();
            names.any(|name| Some(name) != first)
        });
    }

    fn prune(&mut self, buffer: &Buffer) {
        self.pending_reads
            .retain(|_, pending| Arc::strong_count(&pending.lifetime) > 1);
        self.late_reads
            .retain(|link| link.lifetime.strong_count() != 0);
        self.retired.retain(|name, (_, end)| {
            if Instant::now() < *end {
                return true;
            }
            // Playlist polls can outlive a media URL's availability. A later
            // broadcast at this URL needs a fresh job. Readers keep their Arc.
            self.prior_links.remove(name);
            self.matched_clips.remove(name);
            let served = self.served.remove(name);
            let reassigned = self.reassigned.remove(name);
            if let Some(pending) = self.pending_reads.remove(name) {
                pending.retire(&mut self.late_reads, served, reassigned.as_ref());
            }
            buffer.evict(name);
            if !self.readers.contains_key(name) {
                self.shifts.remove(name);
                self.estimates.remove(name);
                self.pending_pts.remove(name);
                self.retired_timeline.remove(name);
                self.startup_offsets.remove(name);
            }
            self.fallback_links.remove(name);
            self.edits.remove(name);
            false
        });
    }
    // Resolve the clock before a delivery, or at the end of a retiring window.
    // A prior slide can have removed the anchor but left a timed prefix.
    fn remember_pts(
        &mut self,
        segments: &[Segment],
        end: usize,
        previous: Option<usize>,
    ) -> Option<i64> {
        let mut pts = match (previous, self.pending_pts.get(&segments[0].name)) {
            (None, Some(&known)) => known,
            (None, None)
                if !self.awaiting_cut
                    && !self
                        .predecessor
                        .as_ref()
                        .is_some_and(|p| adjacent(p, &segments[0])) =>
            {
                return None;
            }
            _ => self.next_pts?,
        };
        for item in &segments[previous.map_or(0, |i| i + 1)..end] {
            pts = self.projected_time(item, pts);
            self.pending_pts.insert(item.name.clone(), pts);
            pts = advance(pts, item);
        }
        Some(pts)
    }

    // A newly measured duration can change the projection from the cursor,
    // but it cannot move a shared link or jump over a fixed position.
    fn projected_time(&self, item: &Segment, projected: i64) -> i64 {
        if let Some(&old) = self.pending_pts.get(&item.name)
            && (self.relinked.contains(&item.name)
                || !self.preserves_order(&item.name, old, projected))
        {
            return old;
        }
        projected
    }

    fn advance_timeline(&mut self) {
        self.startup_offsets.clear();
        let keep =
            |name: &String| self.retired.contains_key(name) || self.readers.contains_key(name);
        self.pending_pts.retain(|name, _| keep(name));
        self.shifts.retain(|name, _| keep(name));
        self.estimates.retain(|name, _| keep(name));
        self.retired_timeline.retain(|name, _| keep(name));
        for name in self.pending_pts.keys() {
            self.retired_timeline
                .entry(name.clone())
                .or_insert(self.generation);
        }
        self.generation += 1;
        self.before_relink = None;
        self.relinked.clear();
    }

    fn estimate(
        &mut self,
        item: &Segment,
        shift: Option<i64>,
        original: Option<i64>,
        pending_replacement: Option<&str>,
        waiting: bool,
        span: Span,
    ) {
        if !self.relinked.contains(&item.name) && !self.shifts.contains_key(&item.name) {
            self.estimates.insert(
                item.name.clone(),
                Estimate {
                    period: item.discontinuity,
                    shift,
                    original: original.map(|s| (s, span)),
                    pending_replacement: pending_replacement.map(str::to_owned),
                    waiting,
                    duration: duration_ticks(item),
                    span,
                },
            );
        }
    }

    // A GET for an earlier page can measure the alternate clock before the
    // first live response. Keep that measurement through further slides.
    fn alternate_shift(&self, first: &Segment) -> Option<i64> {
        self.before_relink.or_else(|| {
            self.estimates
                .get(&first.name)
                .filter(|e| e.period == first.discontinuity)
                .and_then(|e| e.original.map(|(shift, _)| shift))
        })
    }

    // Measure from the adjacent delivery, even if this position already
    // had an estimate before its predecessor switched encoders. Only use
    // the saved clock and its distance when the cursor has slid out.
    fn clock_at(&self, first: &Segment, prior: Option<&Segment>) -> (Option<i64>, Span) {
        if prior.is_none()
            && let Some(e) = self.estimates.get(&first.name)
        {
            return (e.shift, e.span);
        }
        let span = prior.map_or(Span::EMPTY, |item| Span::EMPTY.through(item));
        ((!self.awaiting_cut).then_some(self.shift), span)
    }

    // A cut separates clocks, not pending requests. Keep the positions in
    // every period until a GET supplies that period's first measurement.
    fn estimate_period<'a>(
        &mut self,
        clips: impl Iterator<Item = &'a Segment>,
        period: u64,
        mut unmeasured: Option<String>,
        (shift, mut span): (Option<i64>, Span),
    ) {
        let mut clips = clips.peekable();
        let Some(first) = clips.peek() else { return };
        let alternate = self.alternate_shift(first);
        for item in clips {
            if item.discontinuity == period {
                if self.relinked.contains(&item.name) {
                    unmeasured = Some(item.name.clone());
                }
                self.estimate(item, shift, alternate, unmeasured.as_deref(), true, span);
            } else if !self.estimates.contains_key(&item.name) {
                self.estimate(item, None, None, None, true, span);
            }
            span = span.through(item);
        }
    }

    fn timeline_positions(&self, anchor: &str) -> impl Iterator<Item = (&String, i64)> {
        let timeline = self.retired_timeline.get(anchor);
        self.pending_pts.iter().filter_map(move |(name, &pts)| {
            (self.retired_timeline.get(name) == timeline).then_some((name, pts))
        })
    }

    // Served timestamps and the time shared by two links for the same
    // clip are fixed, even if both links have already left the playlist.
    fn fixed_neighbors(&self, anchor: &str, origin: i64) -> (Boundary, Boundary) {
        let mut lower = Boundary {
            offset: i64::MIN,
            shift: None,
        };
        let mut upper = Boundary {
            offset: i64::MAX,
            shift: None,
        };
        for (name, pts) in self.timeline_positions(anchor) {
            let shift = self.shifts.get(name).copied();
            let fixed = shift.is_some()
                || self.relinked.contains(name)
                || self.retired.contains_key(name) && !self.estimates.contains_key(name);
            if !fixed {
                continue;
            }
            let offset = delta(pts, origin);
            let bound = if offset < 0 { &mut lower } else { &mut upper };
            if offset.unsigned_abs() < bound.offset.unsigned_abs()
                || offset == bound.offset && shift.is_some()
            {
                *bound = Boundary { offset, shift };
            }
        }
        (lower, upper)
    }

    // A correction can fit before the next pending clip, or it can move
    // the remaining clips together. In the latter case the last pending
    // clip must still fit before the next fixed timestamp.
    fn pending_space(&self, anchor: &str, origin: i64, upper: i64) -> (i64, i64) {
        let mut first = upper;
        let mut last = 0;
        for (name, pts) in self.timeline_positions(anchor) {
            if self.estimates.contains_key(name) {
                let offset = delta(pts, origin);
                if offset > 0 && offset < upper {
                    first = first.min(offset);
                    last = last.max(offset);
                }
            }
        }
        (first, upper - last)
    }

    fn preserves_order(&self, anchor: &str, expected: i64, time: i64) -> bool {
        let offset = delta(time, expected);
        if offset == 0 {
            return true;
        }
        // Only successors can move together. Even an unmeasured predecessor
        // needs its slot when the new clock would move this clip backwards.
        if offset < 0 {
            return self.timeline_positions(anchor).all(|(_, pts)| {
                let distance = delta(pts, expected);
                distance >= 0 || distance < offset
            });
        }
        let upper = self.fixed_neighbors(anchor, expected).1.offset;
        let (next, room) = self.pending_space(anchor, expected, upper);
        offset < next.max(room)
    }

    // The first response on either side of a slide can reveal an unmarked
    // encoder reset. Offer that correction to its pending neighbours without
    // letting a retired GET move the live cursor or change a served clip.
    fn complete_estimates(
        &mut self,
        anchor: &str,
        period: u64,
        clock: Option<(i64, i64)>,
        skipped: &[Segment],
    ) {
        if self.estimates.is_empty() {
            return;
        }
        let timeline = self.retired_timeline.get(anchor);
        let Some((time, shift)) = clock else {
            // A fixed replacement cannot measure its neighbours. Settle its successors,
            // not the earlier clips. Those can still measure each other.
            for (name, e) in &mut self.estimates {
                if self.retired_timeline.get(name) == timeline
                    && e.period == period
                    && e.pending_replacement.is_some()
                {
                    e.waiting = false;
                }
            }
            return;
        };
        let origin = self.pending_pts.get(anchor).copied().unwrap_or(time);
        let (lower, upper) = self.fixed_neighbors(anchor, origin);
        // A late response can disagree with both outer clocks. It then
        // becomes the nearest measurement on this side of each neighbour.
        let reset = self
            .estimates
            .get(anchor)
            .is_some_and(|e| e.between_resets(shift));
        // A retired successor settles the replacement just like a live GET.
        // Earlier positions still need the clock from before the replacement.
        let settled = self
            .estimates
            .get(anchor)
            .and_then(|e| e.pending_replacement.clone())
            .filter(|name| {
                self.pending_pts
                    .get(name)
                    .is_some_and(|&t| delta(origin, t) > 0)
            });
        if settled.as_ref() == Some(&self.last) {
            self.relinked.remove(&self.last);
            self.before_relink = None;
            self.shift = shift;
        }
        // New clips between the previous window and this GET do not have
        // estimates yet, but their durations still count for retired URLs.
        let backward = skipped
            .iter()
            .rev()
            .take_while(|s| s.discontinuity == period && !self.estimates.contains_key(&s.name))
            .fold(Span::EMPTY, Span::through);
        let mut clips = Vec::new();
        for (name, e) in &mut self.estimates {
            if e.period != period || self.retired_timeline.get(name) != timeline {
                continue;
            }
            let Some(start) = self.pending_pts.get(name) else {
                continue;
            };
            let offset = delta(*start, origin);
            if offset <= lower.offset || offset >= upper.offset {
                continue;
            }
            let middle = reset && e.between_resets(shift);
            if !e.waiting && !middle {
                continue;
            }
            if offset >= 0 && settled.is_some() && e.pending_replacement == settled {
                e.pending_replacement = None;
                e.original = None;
                e.shift = Some(shift);
            }
            let new_clock = e.shift != Some(shift) && (e.original.is_none() || middle);
            if new_clock {
                e.replace_shift(shift, if offset < 0 { lower.shift } else { upper.shift });
            }
            // At startup even the first live GET can be on the far side of
            // a reset. A late GET can still supply the other clock.
            e.waiting = e.original.is_none() && e.pending_replacement.is_none();
            // Once a delayed clip measures the old clock more precisely,
            // count the remaining durations from it, not the older origin.
            let forward = offset >= 0 && e.shift == Some(shift);
            if new_clock || forward {
                clips.push((offset, e));
            }
        }
        Estimate::measure_spans(clips, backward);
    }

    fn estimate_earlier(
        &mut self,
        clips: &[Segment],
        next: &Segment,
        mut shift: i64,
        prior: Option<i64>,
        mut forward: Span,
    ) {
        // Walk backwards on the measured clock, returning to the original
        // encoder only on the far side of the replacement, not before it.
        let mut backward = Span::EMPTY;
        let mut following = next;
        for earlier in clips.iter().rev() {
            if earlier.discontinuity != following.discontinuity {
                if !self.estimates.contains_key(&earlier.name) {
                    self.estimate(earlier, None, None, None, true, Span::EMPTY);
                }
                continue;
            }
            if self.relinked.contains(&following.name) {
                shift = self.before_relink.unwrap_or(shift);
            }
            // A reset with no discontinuity tag could be on either side
            // of the skipped clip. Keep both measured clocks until its GET.
            backward = backward.through(earlier);
            let original = self.before_relink.or(prior).filter(|&old| old != shift);
            // A replacement can settle its successors, not the clock
            // of the earlier clips. They can still measure each other.
            self.estimate(
                earlier,
                Some(shift),
                original,
                None,
                original.is_none(),
                backward,
            );
            following = earlier;
        }
        // Only a prior GET in the same period can establish a forward
        // span. Across a cut the latest GET is the measured origin.
        if prior.is_some() && forward.rounding != 0 {
            for item in clips
                .iter()
                .take_while(|s| s.discontinuity == next.discontinuity)
            {
                if let Some(e) = self.estimates.get_mut(&item.name) {
                    if let Some((_, span)) = &mut e.original {
                        *span = forward;
                    } else {
                        e.span = forward;
                    }
                }
                forward = forward.through(item);
            }
        }
    }

    fn remember_startup(&mut self, clips: &[Segment], end: usize, view: &View) {
        let elapsed = clips[..end].iter().fold(0, advance);
        for offset in self.startup_offsets.values_mut() {
            *offset = (*offset - elapsed) & timing::MASK;
        }
        let first = &view.window.segments[0];
        // An unchanged prefix can still precede a replaced URL. Its original
        // link may provide the first timestamp, even without a window slide.
        if end == 0 && !self.estimates.contains_key(&first.name) {
            self.estimate(first, None, None, None, true, Span::EMPTY);
        }
        // A slide can retire a whole period before any response arrives.
        // Each period needs its own positions. Only the one supplying the
        // first response will have a known clock at startup.
        for group in clips[..end].chunk_by(|a, b| a.discontinuity == b.discontinuity) {
            self.estimate_period(
                group.iter().chain(std::iter::once(first)),
                group[0].discontinuity,
                self.pending_replacement(&group[0], None),
                (None, Span::EMPTY),
            );
        }
        // Replaced links can fall on either side of the new window start.
        let mut offset = -elapsed & timing::MASK;
        for clip in clips {
            if !view.links.contains_key(&clip.name) {
                self.startup_offsets.insert(clip.name.clone(), offset);
            }
            offset = advance(offset, clip);
        }
    }

    fn resolve_startup(&mut self, start: i64, period: Option<u64>, offset: i64, backward: Span) {
        let mut replacements = HashSet::new();
        let first = self.view.as_ref().map(|v| &v.window.segments[0].name);
        let clips = self
            .estimates
            .iter_mut()
            .filter_map(|(name, e)| {
                let position = if Some(name) == first {
                    0
                } else {
                    delta(*self.startup_offsets.get(name)?, 0)
                };
                // Both links are fixed, but their duration still counts once.
                // Positions beyond the first live clip are in the caller's span.
                if !e.waiting && (position > 0 || !replacements.insert(position)) {
                    return None;
                }
                // Across a cut only the position is known until a GET
                // measures that period's clock.
                e.shift = (Some(e.period) == period).then_some(self.shift);
                e.original = None;
                Some((position - offset, e))
            })
            .collect();
        Estimate::measure_spans(clips, backward);
        self.estimates
            .retain(|name, e| e.waiting || !self.startup_offsets.contains_key(name));
        for (name, offset) in self.startup_offsets.drain() {
            self.pending_pts
                .insert(name, (start + offset) & timing::MASK);
        }
    }

    // A replacement's own timestamp cannot tell us which encoder supplies
    // its successor, even when this is the first response at startup.
    fn pending_replacement(&self, first: &Segment, last: Option<usize>) -> Option<String> {
        if self.relinked.contains(&self.last) {
            return Some(self.last.clone());
        }
        self.estimates
            .get(&first.name)
            .filter(|_| last.is_none())
            .and_then(|e| e.pending_replacement.clone())
    }

    fn preserve_timing(&mut self, old: &View, view: &View) {
        // Time outgoing links before moving the cursor or losing an anchor.
        let clips = &old.window.segments;
        let last = clips.iter().rposition(|s| s.name == self.last);
        let first = &view.window.segments[0];
        let overlap = clips.iter().position(|s| same_position(s, first));
        if clips[last.unwrap_or(0)..]
            .iter()
            .any(|s| !view.links.contains_key(&s.name))
        {
            if let Some(end) = self.remember_pts(clips, clips.len(), last) {
                let successor = adjacent(old.edge(), first).then_some(first);
                if successor.is_some() {
                    self.pending_pts.insert(first.name.clone(), end);
                }
                let remaining = &clips[last.map_or(0, |i| i + 1)..];
                let next = remaining.first().unwrap_or(first);
                // A retired response can measure a new period without moving
                // the cursor. Only an adjacent predecessor still anchors it.
                let prior = self
                    .last_played(old)
                    .filter(|p| last.is_some() || adjacent(p, next));
                // A replacement at the window start has an exact timestamp
                // rather than an estimate. Its successors still need a clock,
                // even if a retired GET timed the window before the first live GET.
                let period = prior.map_or(next.discontinuity, |clip| clip.discontinuity);
                self.estimate_period(
                    remaining.iter().chain(successor),
                    period,
                    self.pending_replacement(&clips[0], last),
                    self.clock_at(next, prior),
                );
            } else if self.last.is_empty() {
                if let Some(start) =
                    overlap.or_else(|| adjacent(old.edge(), first).then_some(clips.len()))
                {
                    self.remember_startup(clips, start, view);
                } else {
                    self.startup_offsets.clear();
                }
            }
        }
        // Carry timing, never bytes, between links for the same position.
        // The last delivery can already have slid out of both windows.
        if let Some(start) = overlap {
            for (prior, moved) in clips[start..].iter().zip(&view.window.segments) {
                if prior.name == moved.name || !same_position(prior, moved) {
                    continue;
                }
                self.estimates.remove(&moved.name);
                if let Some(&offset) = self.startup_offsets.get(&prior.name) {
                    // Either link can supply the first timestamp after both
                    // retire. Retain the period but never round either link.
                    self.startup_offsets.insert(moved.name.clone(), offset);
                    for link in [prior, moved] {
                        self.estimate(link, None, None, None, false, Span::EMPTY);
                    }
                } else {
                    self.estimates.remove(&prior.name);
                }
                self.relinked.insert(moved.name.clone());
                if prior.name == self.last {
                    self.last.clone_from(&moved.name);
                    self.used.insert(moved.name.clone());
                    if let Some(next) = self.next_pts {
                        self.pending_pts
                            .insert(moved.name.clone(), rewind(next, moved));
                    }
                } else if let Some(&pts) = self.pending_pts.get(&prior.name) {
                    self.pending_pts.insert(moved.name.clone(), pts);
                }
            }
        }
    }

    // The origin can reuse URLs before a successor passes validation or
    // clears the startup reserve. After a switch use the player's timeline.
    fn observe_candidate(&mut self, buffer: &Buffer, raw: &View, local: &View) {
        let complete = if self.splice.is_some() { local } else { raw };
        self.observe_links(buffer, &complete.links, false);
    }

    // A link can still be in flight, or turn up on a stale mirror, after
    // the primary has stopped advertising it.
    fn known_links<'a>(&'a self, name: &str, url: &'a String) -> impl Iterator<Item = &'a String> {
        std::iter::once(url)
            .chain(self.prior_links.get(name).into_iter().flatten())
            .chain(self.fallback_links.get(name).into_iter().flatten())
            .chain(
                self.pending_reads
                    .get(name)
                    .into_iter()
                    .flat_map(|p| p.urls.keys()),
            )
    }

    // Observe new bindings *before* fetching or changing links. Losing a
    // binding isn't evidence of reuse: two positions may have shared the
    // same URL all along and only one may have moved to a mirror.
    fn observe_links<'a>(
        &mut self,
        buffer: &Buffer,
        links: impl IntoIterator<Item = (&'a String, &'a String)>,
        publishing: bool,
    ) {
        let Some(view) = &self.view else { return };
        // The raw page includes positions held back at startup. Its names
        // correspond to player positions only before the first splice.
        let raw = self.active.and_then(|i| self.peers[i].raw.as_ref());
        let mut added = HashMap::new();
        for (name, url) in links {
            if view.links.get(name) == Some(url) {
                continue;
            }
            if self.reassigned.get(name).is_some_and(|v| v.contains(url)) {
                // A stale mirror cannot undo a move. Publishing a changed
                // binding can: D at 13, then 12, then 13 is *two* moves.
                if !publishing {
                    continue;
                }
            } else if self.prior_links.get(name).is_some_and(|v| v.contains(url))
                || self
                    .fallback_links
                    .get(name)
                    .is_some_and(|v| v.contains(url))
                || (self.splice.is_none() && raw.and_then(|v| v.links.get(name)) == Some(url))
            {
                continue;
            }
            // Verified names for one untrimmed clip own the same position.
            // Multiple *new* positions sharing a URL displace every old one.
            let position = self.matched_clips.get(name).unwrap_or(name);
            let owner = added.entry(url).or_insert(Some(position));
            if *owner != Some(position) {
                *owner = None;
            }
        }
        if added.is_empty() {
            return;
        }
        self.late_reads
            .retain(|link| link.lifetime.strong_count() != 0 && !added.contains_key(&link.url));
        let listed = self.view.iter().flat_map(|old| &old.links);
        let retired = self.retired.iter().map(|(name, (url, _))| (name, url));
        let loses_link = |name: &String, url: &String| {
            added
                .get(url)
                .is_some_and(|owner| *owner != Some(self.matched_clips.get(name).unwrap_or(name)))
        };
        let mut changes = Vec::new();
        for (name, url) in retired.chain(listed) {
            let moved: Vec<_> = self
                .known_links(name, url)
                .filter(|link| loses_link(name, link))
                .cloned()
                .collect();
            if moved.is_empty() {
                continue;
            }
            // A completed download can belong to two names after a verified
            // handoff. Share it before either name loses the binding, so the
            // order of the listed and retired entries cannot decide eligibility.
            for link in &moved {
                self.reuse_download(buffer, name, link);
            }
            changes.push((name, moved));
        }
        for (name, moved) in changes {
            // HEAD and prefetch can cache a different encoding than the last
            // GET. A job from an already displaced URL cannot vouch for itself
            // when this or another URL moves again.
            let displaced = self.reassigned.entry(name.clone()).or_default();
            let completed = match self.edits.get(name) {
                Some(edit) => vec![edit.clone()],
                None => buffer.cached(name),
            };
            for clip in completed {
                if !displaced.contains(&clip.url) {
                    self.served
                        .entry(name.clone())
                        .or_default()
                        .insert(Sha256::digest(&clip.bytes).into());
                }
            }
            displaced.extend(moved);
        }
        // Inherited history includes names about to enter the view. Drop
        // displaced claims even for those not yet listed or retired.
        self.prior_links.retain(|name, links| {
            links.retain(|url| !loses_link(name, url));
            !links.is_empty()
        });
        if !publishing {
            return;
        }
        // A published return restores every name at the verified position.
        // Interrupt each name's older reads and detach its unproven jobs
        // before allowing new reads to use that URL again.
        self.reassigned.retain(|name, displaced| {
            let position = self.matched_clips.get(name).unwrap_or(name);
            displaced.retain(|url| {
                if added.get(url) != Some(&Some(position)) {
                    return true;
                }
                let proofs = self.served.get(name);
                if let Some(pending) = self.pending_reads.get_mut(name) {
                    pending.restore_link(url);
                }
                buffer.restore_link(name, url, |clip| {
                    let digest: [u8; 32] = Sha256::digest(&clip.bytes).into();
                    proofs.is_some_and(|set| set.contains(&digest))
                });
                false
            });
            !displaced.is_empty()
        });
    }

    fn publish(&mut self, view: View, buffer: &Buffer) -> String {
        self.observe_links(buffer, &view.links, true);
        self.publish_observed(view)
    }

    fn publish_observed(&mut self, view: View) -> String {
        let now = Instant::now();
        if let Some(old) = self.view.take() {
            self.preserve_timing(&old, &view);
            // Keep the last delivery's program date for replay checks across
            // gaps. Only adjacent clips inherit its decoder clock directly.
            self.predecessor = self
                .last_played(&old)
                .filter(|last| !view.links.contains_key(&last.name))
                .cloned();
            for (name, url) in old.links {
                if let Some(next) = view.links.get(&name) {
                    if next != &url {
                        self.prior_links.entry(name).or_default().insert(url);
                    }
                } else if let Some(available) = self.availability.remove(&name)
                    && let Some(until) = now.checked_add(available)
                {
                    self.retired.insert(name, (url, until));
                }
            }
        }
        let duration = view.window.duration();
        for item in &view.window.segments {
            self.retired.remove(&item.name);
            self.retired_timeline.remove(&item.name);
            let span = interval(duration + item.duration);
            let available = self.availability.entry(item.name.clone()).or_default();
            *available = (*available).max(span);
        }
        self.relinked
            .retain(|s| *s == self.last || view.links.contains_key(s));
        self.used.retain(|s| view.links.contains_key(s));
        let body = view.player_body();
        self.view = Some(view);
        body
    }

    // A completed job can predate a move or contain the intervening clip.
    // Require proof only for that URL, not the position's other encodings.
    fn accepts_copy(
        &self,
        name: &str,
        clip: &Clip,
        request: Option<&ReadRequest>,
        digest: impl FnOnce() -> [u8; 32],
    ) -> bool {
        let interrupted = request.is_some_and(|read| {
            self.pending_reads
                .get(name)
                .and_then(|pending| pending.urls.get(&clip.url))
                .is_some_and(|since| *since > read.generation)
        });
        let displaced = self
            .reassigned
            .get(name)
            .is_some_and(|set| set.contains(&clip.url));
        !(interrupted || displaced)
            || self
                .served
                .get(name)
                .is_some_and(|proofs| proofs.contains(&digest()))
    }

    fn accepts_download(&self, name: &str, clip: &Clip) -> bool {
        self.accepts_copy(name, clip, None, || Sha256::digest(&clip.bytes).into())
    }

    fn match_position(&mut self, prior: &str, name: &str) {
        let position = self
            .matched_clips
            .entry(prior.to_owned())
            .or_insert_with(|| prior.to_owned())
            .clone();
        self.matched_clips.insert(name.to_owned(), position);
    }

    // A new name for the same full clip inherits both sides of the check:
    // which URLs moved and which copies are still safe at those URLs.
    fn inherit_history(&mut self, prior: &str, name: &str) {
        if let Some(moved) = self.reassigned.get(prior).cloned() {
            self.reassigned
                .entry(name.to_owned())
                .or_default()
                .extend(moved);
        }
        if let Some(proofs) = self.served.get(prior).cloned() {
            self.served
                .entry(name.to_owned())
                .or_default()
                .extend(proofs);
        }
    }

    fn reuse_download(&self, buffer: &Buffer, name: &str, url: &str) {
        self.share_download(buffer, name, name, url);
    }

    // A switch validates its first clip before registering its new name.
    // Any verified name at the old position can hold the completed download,
    // even when the immediately preceding feed used a different URL.
    fn share_download(&self, buffer: &Buffer, known: &str, target: &str, url: &str) {
        let share = |source: &str| {
            if source != target {
                buffer.share_clip(source, target, url, |clip| {
                    self.accepts_download(source, clip)
                });
            }
        };
        let Some(position) = self.matched_clips.get(known) else {
            return share(known);
        };
        for (other, matched) in &self.matched_clips {
            if matched == position {
                share(other);
            }
        }
    }

    fn prefetch(&self, buffer: &Buffer, plan: &Plan) {
        self.reuse_download(buffer, &plan.name, &plan.url);
        buffer.prefetch_for(&plan.name, &plan.url);
    }

    fn begin_read(&mut self, buffer: &Buffer, plan: &Plan, deliver: bool) -> ReadRequest {
        // The copy under a verified earlier name may be for a backup,
        // not the first link we try. Sharing never starts a download.
        for url in plan.urls() {
            self.reuse_download(buffer, &plan.name, url);
        }
        if deliver {
            *self.readers.entry(plan.name.clone()).or_default() += 1;
        }
        let pending = self.pending_reads.entry(plan.name.clone()).or_default();
        for url in plan.urls() {
            pending.urls.entry(url.clone()).or_default();
        }
        ReadRequest {
            lifetime: pending.lifetime.clone(),
            generation: pending.generation,
        }
    }

    // A slide can assign the clock after a GET starts. Release it only after
    // the last reader has captured it, even when a download fails.
    fn finish_read(
        &mut self,
        source: Option<usize>,
        name: &str,
        clip: Option<&Clip>,
    ) -> Option<i64> {
        let listed = self
            .view
            .as_ref()
            .is_some_and(|v| v.links.contains_key(name));
        let replaying =
            source.is_none() || !listed || self.active != source || self.used.contains(name);
        let replay = replaying.then(|| {
            let pts = clip.and_then(|c| timing::first_video(&c.bytes));
            // A retired URL can supply the very first clock. Its position
            // fixes the start of the current page, not the live cursor.
            let startup = self.startup_offsets.get(name).copied();
            if let Some(offset) = startup
                && let Some(raw) = pts
                && let Some(view) = &self.view
            {
                let start = (raw - offset) & timing::MASK;
                self.pending_pts
                    .insert(view.window.segments[0].name.clone(), start);
                let period = self.estimates.get(name).map(|e| e.period);
                // The first estimate includes its own duration. Count only
                // the intervening clips if our anchor is later in this view.
                let position = delta(offset, 0);
                let backward = view
                    .window
                    .segments
                    .iter()
                    .skip(1)
                    .take_while(|s| {
                        position > 0 && self.startup_offsets.get(&s.name) != Some(&offset)
                    })
                    .fold(Span::EMPTY, Span::through);
                self.resolve_startup(start, period, position, backward);
            }
            let shift = self.replay_shift(name, None, pts);
            if pts.is_some() && self.estimates.contains_key(name) {
                self.record_late_timing(name, pts, shift);
            } else if pts.is_some()
                && self.pending_pts.contains_key(name)
                && !self.shifts.contains_key(name)
            {
                // The replacement may be the current cursor or already retired.
                // Share its shift without advancing playback or moving the clip.
                if self.last == name && self.relinked.contains(name) {
                    self.before_relink.get_or_insert(self.shift);
                    self.shift = shift;
                }
                for e in self
                    .estimates
                    .values_mut()
                    .filter(|e| e.waiting && e.pending_replacement.as_deref() == Some(name))
                {
                    e.replace_shift(shift, None);
                }
                self.shifts.insert(name.into(), shift);
            }
            shift
        });
        let readers = self.readers.get_mut(name).unwrap();
        *readers -= 1;
        if *readers == 0 {
            self.readers.remove(name);
            if !listed && !self.retired.contains_key(name) {
                self.shifts.remove(name);
                self.estimates.remove(name);
                self.pending_pts.remove(name);
                self.retired_timeline.remove(name);
                self.startup_offsets.remove(name);
            }
        }
        replay
    }

    // Capture timing before pruning. Only a delivery or a replacement URL
    // has an exact time. For a late clip on the same clock, keep the measured
    // spacing within the precision of a rounded playlist duration.
    fn replay_shift(&self, name: &str, projected: Option<i64>, pts: Option<i64>) -> i64 {
        let expected = self.pending_pts.get(name).copied().or(projected);
        let estimate = self.estimates.get(name);
        match (expected.zip(pts), estimate) {
            (Some((expected, raw)), estimate) => estimate
                .and_then(|e| e.span.matching_shift(expected, raw, e.shift?, e.original))
                .filter(|&shift| self.preserves_order(name, expected, raw + shift))
                .unwrap_or_else(|| delta(expected, raw)),
            (None, Some(e)) => e.shift.unwrap_or_default(),
            (None, None) => self.shifts.get(name).copied().unwrap_or_default(),
        }
    }

    fn record_late_timing(&mut self, name: &str, pts: Option<i64>, shift: i64) {
        if let Some(raw) = pts
            && let Some(e) = self.estimates.get(name)
            && (e.waiting || e.between_resets(shift))
        {
            let time = (raw + shift) & timing::MASK;
            self.complete_estimates(name, e.period, Some((time, shift)), &[]);
        }
        self.record_timing(name, pts, shift);
    }

    // Refine the pending positions on this clock, not the next encoder's
    // rounding origin. Only move a different clock if the previous clip
    // would otherwise overtake it. Fixed timestamps never move.
    fn adjust_pending(&mut self, name: &str, origin: i64, time: i64, shift: i64) {
        let upper = self.fixed_neighbors(name, origin).1.offset;
        let timeline = self.retired_timeline.get(name);
        let period = self.estimates.get(name).map(|e| e.period);
        let mut pending = Vec::new();
        for (key, start) in &mut self.pending_pts {
            if self.retired_timeline.get(key) != timeline {
                continue;
            }
            let Some(e) = self.estimates.get(key) else {
                continue;
            };
            let offset = delta(*start, origin);
            if offset > 0 && offset < upper {
                let independent = e.original.is_some()
                    || e.shift
                        .is_some_and(|s| s != shift || Some(e.period) != period);
                pending.push((offset, independent, start));
            }
        }
        pending.sort_unstable_by_key(|&(offset, ..)| offset);
        let correction = delta(time, origin);
        let mut last = correction;
        let mut count = 0;
        for &(offset, independent, _) in &pending {
            if independent && last < offset {
                break;
            }
            last = offset + correction;
            count += 1;
        }
        if last < upper {
            for (offset, _, start) in pending.into_iter().take(count) {
                *start = (time + offset) & timing::MASK;
            }
        }
    }

    fn record_timing(&mut self, name: &str, pts: Option<i64>, shift: i64) {
        if let Some(raw) = pts {
            let time = (raw + shift) & timing::MASK;
            if let Some(&origin) = self.pending_pts.get(name)
                && time != origin
            {
                self.adjust_pending(name, origin, time, shift);
            }
            self.pending_pts.insert(name.into(), time);
        }
        self.estimates.remove(name);
        self.shifts.insert(name.into(), shift);
    }

    fn deliver(&mut self, item: &Segment, view: &View, clip: &Clip) -> Bytes {
        let now = Instant::now();
        let segments = &view.window.segments;
        let index = segments.iter().position(|s| s.name == item.name).unwrap();
        let before = &segments[..index];
        let previous = before.iter().rposition(|s| s.name == self.last);
        let exact = self
            .pending_pts
            .get(&item.name)
            .copied()
            .filter(|_| self.relinked.contains(&item.name));
        let expected = self
            .remember_pts(segments, index, previous)
            .map(|pts| self.projected_time(item, pts))
            .or(exact);
        let predecessor = self
            .predecessor
            .take()
            .filter(|p| adjacent(p, &segments[0]));
        let prior = previous.map(|i| &before[i]).or(predecessor.as_ref());
        let first_unseen = previous.map_or(0, |i| i + 1);
        let follows = prior.is_some() && first_unseen == index;
        if !self.failed_segments.is_empty() {
            // A failure behind the cursor is stale regardless of which request finished first.
            self.retain_failures(|name| segments[index + 1..].iter().any(|s| s.name == *name));
        }
        // Parallel GETs can cross a cut or encoder reset out of order. next_pts
        // belongs to the first unseen clip, not necessarily the one that arrived.
        let pts = timing::first_video(&clip.bytes);
        let first = &segments[0];
        let skipped = &before[first_unseen..];
        let unmeasured = self.pending_replacement(first, previous);
        let crosses_relink =
            unmeasured.is_some() || skipped.iter().any(|s| self.relinked.contains(&s.name));
        // Only the replacement itself must agree exactly with the old URL.
        // If its successor arrived first, its clock may still be continuous.
        let reference = prior.or_else(|| {
            (crosses_relink || self.estimates.contains_key(&first.name)).then_some(first)
        });
        let clock = self.clock_at(&segments[first_unseen], prior);
        let (measured, span) = clock;
        if expected.is_some()
            && let Some(anchor) = reference
            && anchor.discontinuity != item.discontinuity
        {
            self.estimate_period(skipped.iter(), anchor.discontinuity, unmeasured, clock);
        }
        // A retired GET may have established the clock on the far side of a
        // discontinuity without advancing the live cursor.
        if let Some(shift) = measured {
            self.shift = shift;
        }
        // A retired GET after a broadcast switch can measure the new
        // encoder without taking the live cursor out of handoff mode.
        let unmeasured = measured.is_none();
        let cut = unmeasured || reference.is_some_and(|p| p.discontinuity != item.discontinuity);
        let earlier_shift = reference.filter(|_| !cut).map(|_| self.shift);
        if cut {
            // Never compare the new period with a pre-cut replacement.
            self.before_relink = None;
        } else if crosses_relink || exact.is_some() {
            self.before_relink = self.alternate_shift(first).or(Some(self.shift));
        }
        if self.awaiting_cut && unmeasured
            || exact.is_some()
            || reference.is_none() && expected.is_some()
        {
            self.shift = expected
                .zip(pts)
                .map_or(0, |(expected, raw)| delta(expected, raw));
        } else if let (Some(expected), Some(raw)) = (expected, pts) {
            let alternate = if previous.is_none() && first.discontinuity == item.discontinuity {
                self.alternate_shift(first)
            } else {
                self.before_relink
            };
            let distance = skipped.iter().fold(span, Span::through);
            if !cut
                && let Some(shift) = distance.matching_shift(
                    expected,
                    raw,
                    self.shift,
                    alternate.map(|s| (s, distance)),
                )
                && self.preserves_order(&item.name, expected, raw + shift)
            {
                self.shift = shift;
            } else {
                self.counters.resets += 1;
                self.shift = delta(expected, raw);
            }
        }
        let (output, shift) = shifted(&clip.bytes, self.shift);
        self.shift = shift;
        // At startup a later GET can supply the first clock. Record earlier
        // positions now, while the playlist still contains their durations.
        if expected.is_none()
            && let Some(raw) = pts
        {
            let mut start = (raw + shift) & timing::MASK;
            for earlier in before.iter().rev() {
                if self.shifts.contains_key(&earlier.name)
                    || self.pending_pts.contains_key(&earlier.name)
                {
                    break;
                }
                start = rewind(start, earlier);
                self.pending_pts.insert(earlier.name.clone(), start);
            }
            self.resolve_startup(
                start,
                Some(item.discontinuity),
                0,
                before.iter().fold(Span::EMPTY, Span::through),
            );
        }
        let following = pts
            .filter(|_| exact.is_none())
            .map(|raw| ((raw + shift) & timing::MASK, shift));
        self.complete_estimates(&item.name, item.discontinuity, following, skipped);
        self.estimate_earlier(skipped, item, shift, earlier_shift, span);
        if pts.is_some() && !self.relinked.contains(&item.name) {
            self.before_relink = None;
        }
        self.next_pts = pts.map(|t| advance(t + shift, item));
        self.record_timing(&item.name, pts, shift);
        if let Some(last) = self.last_delivery
            && (self.awaiting_cut || !self.last.is_empty())
        {
            let gap = now.duration_since(last).as_secs_f64();
            self.counters.longest = self.counters.longest.max(gap);
            if self.awaiting_cut {
                self.counters.gap = Some(gap);
                self.counters.shortfall = self
                    .play_until
                    .map(|until| now.saturating_duration_since(until).as_secs_f64());
            }
        }
        let continuous =
            follows || self.awaiting_cut && self.splice.as_ref().is_some_and(|sw| sw.seamless);
        self.awaiting_cut = false;
        let runway = if continuous { self.runway() } else { 0.0 };
        let duration = self.upstream_view().unwrap_or(view).window.duration();
        self.play_until = now.checked_add(interval((runway + item.duration).min(duration)));
        self.last_delivery = Some(now);
        self.last_access = Some(now);
        self.last.clone_from(&item.name);
        self.delivered_until = view.delivered_until(index);
        // A second feed may arrive after this delivery. Share the cached bytes.
        if view.window.live {
            self.last_media = Some(clip.bytes.clone());
        }
        self.used.insert(item.name.clone());
        self.counters.delivered += clip.bytes.len() as u64;
        self.preferred = None;
        if clip.url != view.links[&item.name] {
            self.counters.rescues += 1;
            self.preferred = self.peers.iter().position(|p| {
                p.raw
                    .as_ref()
                    .is_some_and(|v| v.links.values().any(|u| u == &clip.url))
            });
        }
        if let Some(i) = self.preferred.or(self.active) {
            self.peers[i].transfer = clip.elapsed;
            self.peers[i].failures = 0;
        }
        output
    }
}

type ProbeReference = (View, Segment, Option<Bytes>);

pub struct Engine {
    state: Mutex<State>,
    reload: Mutex<()>,
    aligning: Arc<Mutex<()>>,
    buffer: Buffer,
}
impl Engine {
    pub fn new(sources: Vec<Broadcast>, loader: Arc<dyn Loader>) -> Arc<Self> {
        let state = State {
            peers: sources.into_iter().map(Peer::new).collect(),
            ..State::default()
        };
        Arc::new(Self {
            state: Mutex::new(state),
            buffer: Buffer::new(loader),
            reload: Mutex::new(()),
            aligning: Arc::default(),
        })
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn begin_discovery(&self) {
        self.state.lock().unwrap().provisional = true;
    }

    /// Finish discovery without renumbering the feeds used by the player,
    /// existing segment URLs or in-flight probes.
    #[cfg(feature = "desktop")]
    pub(crate) fn merge_sources(&self, choices: Vec<Broadcast>) {
        let mut state = self.state.lock().unwrap();
        state.provisional = false;
        for source in choices {
            if let Some(peer) = state.peers.iter_mut().find(|p| {
                p.knows(&source.url)
                    || p.url
                        .preview
                        .as_deref()
                        .is_some_and(|option| source.backups.contains(option))
            }) {
                // The fast preview already owns the local timeline. Preserve
                // the preferred playlist as a resolved mirror of that feed.
                if !peer.knows(&source.url) {
                    peer.previous.push(source.url);
                }
                for backup in source.backups {
                    if peer.url.preview.as_deref() != Some(&backup)
                        && !peer.backups.contains(&backup)
                    {
                        peer.backups.push_back(backup);
                    }
                }
            } else {
                state.peers.push(Peer::new(source));
            }
        }
    }

    pub fn active(&self) -> bool {
        let s = self.state.lock().unwrap();
        // A catalog refresh must not destroy URLs still owed to the player.
        s.last_access.is_some() || !s.retired.is_empty()
    }
    pub fn expire(&self) {
        let mut s = self.state.lock().unwrap();
        s.prune(&self.buffer);
        if let (Some(last), Some(duration)) = (s.last_access, s.session_duration())
            && last.elapsed().as_secs_f64() >= duration
        {
            s.last.clear();
            s.predecessor = None;
            s.last_media = None;
            s.last_access = None;
            s.delivered_until = None;
            s.used.clear();
            s.advance_timeline();
            s.clear_failures();
            s.shift = 0;
            s.awaiting_cut = false;
            s.next_pts = None;
            s.play_until = None;
            s.preferred = None;
            for p in &mut s.peers {
                p.evidence = None;
            }
        }
        // A HEAD request can refill the cache after expiry without starting
        // playback. Leave the first segment alone during initial startup.
        if s.last_access.is_none() && s.view.is_some() {
            if s.retired.is_empty() {
                self.buffer.retain(&[]);
            } else {
                s.retain_downloads(&self.buffer, &[]);
            }
        }
    }
    pub fn status(&self) -> Value {
        let s = self.state.lock().unwrap();
        let c = &s.counters;
        let alternatives:Vec<_>=s.peers.iter().enumerate().filter(|(i,_)|Some(*i)!=s.active)
            .map(|(_,p)|{let e=p.evidence.as_ref();
                json!({"state":if p.failures>0 || (p.raw.is_some()&&!p.healthy()){"unreliable"}else{e.map_or("unverified",|e|e.kind)},
                    "codec":e.map_or("",|e|e.codec.as_str()),"bitrate":e.map_or(0,|e|e.bitrate),"offsetSeconds":e.map(|e|e.offset)})}).collect();
        json!({"activeSource":s.active.map(|i|i+1),"sourceCount":s.peers.len(),
            "startupPlaylistBytes":c.startup,"startupRejections":c.rejected,"deliveredBytes":c.delivered,
            "mediaBytes":self.buffer.transferred.load(Ordering::Relaxed),"sampleBytes":c.sampled,
            "standbyPlaylistBytes":c.standby,"alignedRecoveries":c.rescues,"emergencySwitches":c.emergency,
            "seamlessSwitches":c.seamless,"skippedRepeatWindows":c.repeats,
            "lastDeliverySecondsAgo":s.last_delivery.map(|t|t.elapsed().as_secs_f64()),
            "longestDeliveryGapSeconds":c.longest,"lastHandoffGapSeconds":c.gap,
            "lastHandoffShortfallSeconds":c.shortfall,"lastHandoffReason":c.cause,
            "lastHandoffSecondsAgo":c.switched_at.map(|t|t.elapsed().as_secs_f64()),
            "lastHandoffFromSource":c.switched_from,"lastHandoffTailSeconds":c.tail_seconds,
            "overlapTrims":c.overlap_trims,"lastOverlapTrimSeconds":c.last_trim,"lastAlignment":c.alignment,
            "playlistRegressions":c.rollbacks,"liveEdgeErrors":c.errors,"unknownSegments":c.missed,
            "playlistRetries":c.refresh.retries,"playlistRetryBytes":c.refresh.bytes,
            "playlistRecoveries":c.refresh.recovered,"playlistTimeouts":c.refresh.timeouts,
            "playlistReadFailures":c.refresh.failed,"playlistRewriteFailures":c.refresh.rewrite,
            "stalledPlaylists":c.stalls,"deferredSwitches":c.deferred,"timestampCorrections":c.resets,
            "estimatedBufferSeconds":s.runway(),
            "lastSequence":s.view.as_ref().map(View::edge_number),"playlistAgeSeconds":s.active.map(|i|s.peers[i].age()),
            "alternatives":alternatives})
    }
    pub fn expires_in(&self) -> Option<Duration> {
        let s = self.state.lock().unwrap();
        let now = Instant::now();
        let release = s
            .last_access
            .zip(s.session_duration())
            .map(|(last, duration)| interval(duration).saturating_sub(last.elapsed()));
        s.retired
            .values()
            .map(|(_, end)| end.saturating_duration_since(now))
            .chain(release)
            .min()
    }
    fn race(&self, indices: &[usize], tx: mpsc::Sender<(usize, Result<Loaded>)>) {
        let s = self.state.lock().unwrap();
        for &i in indices {
            let url = s.peers[i].url.clone();
            let loader = self.buffer.loader.clone();
            let tx = tx.clone();
            thread::spawn(move || {
                let _ = tx.send((i, Loaded::load(loader.as_ref(), &url, i)));
            });
        }
    }

    fn try_start(&self, index: usize, view: View) -> Option<(usize, View, Clip)> {
        let view = view.startup();
        let first = view.start_segment();
        let url = &view.links[&first.name];
        match self
            .buffer
            .fetch_clip(&first.name, url, interval(view.window.target))
        {
            Ok(clip) => {
                // A failed live mirror must leave the validated recording cached.
                self.buffer.retain(&[url]);
                Some((index, view, clip))
            }
            Err(_) => {
                let mut s = self.state.lock().unwrap();
                s.counters.rejected += 1;
                s.peers[index].failures += 1;
                None
            }
        }
    }

    fn startup(&self) -> Result<String> {
        let (indices, live_only) = {
            let s = self.state.lock().unwrap();
            (
                (0..s.peers.len()).collect::<Vec<_>>(),
                s.provisional || s.peers.len() > 1,
            )
        };
        let (tx, probes) = mpsc::channel();
        self.race(&indices, tx);
        let record = |(i, result): (usize, Result<Loaded>)| {
            let loaded = result.ok()?;
            if live_only && !loaded.view.window.live {
                return None;
            }
            let mut s = self.state.lock().unwrap();
            s.counters.startup += loaded.bytes;
            // Until startup succeeds, nothing has been published to match.
            s.peers[i].commit(loaded);
            Some(i)
        };
        let mut ready = Vec::new();
        let mut deadline = None::<Instant>;
        loop {
            let result = match deadline {
                Some(end) => probes
                    .recv_timeout(end.saturating_duration_since(Instant::now()))
                    .ok(),
                None => probes.recv().ok(),
            };
            let Some(response) = result else { break };
            let Some(i) = record(response) else { continue };
            let s = self.state.lock().unwrap();
            let peer = &s.peers[i];
            if deadline.is_none() {
                let target = peer.raw.as_ref().unwrap().window.target;
                deadline = Instant::now().checked_add(interval(target / 2.0));
            }
            ready.push((i, peer.headroom()));
        }
        ready.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        // The ranking window only limits startup latency. If the ranked feeds
        // fail validation, consume later responses before giving up.
        let ranked = ready.into_iter().map(|(i, _)| i);
        let mut unranked = indices.len() - ranked.len();
        let late = probes
            .into_iter()
            .filter_map(record)
            .inspect(|_| unranked -= 1);
        let mut finished = None;
        let playable = ranked.chain(late).find_map(|i| {
            let s = self.state.lock().unwrap();
            let view = s.peers[i].raw.clone().unwrap();
            if !view.window.live && s.peers[i].has_mirrors() {
                // One broadcast can have both ended and still-live mirrors.
                finished = Some((i, view));
                return None;
            }
            drop(s);
            self.try_start(i, view)
        });
        self.state.lock().unwrap().counters.rejected += unranked as u64;
        let mirrored = |i| {
            self.mirror(i, MirrorRequest::Playlist, |view, _| {
                if live_only && !view.window.live {
                    return None;
                }
                self.try_start(i, view.clone())
            })
            .map(|(_, start)| start)
        };
        let (i, view, clip) = playable
            .or_else(|| indices.into_iter().find_map(mirrored))
            .or_else(|| finished.and_then(|(i, view)| self.try_start(i, view)))
            .context("no playable source")?;
        let mut s = self.state.lock().unwrap();
        s.peers[i].transfer = clip.elapsed;
        s.active = Some(i);
        Ok(s.publish(view, &self.buffer))
    }

    fn mirror_playlist(&self, i: usize, ending: Option<&View>) -> Option<View> {
        // A replacement for a failed, stalled or ended playlist must serve media
        // at the playback position before it can displace the original URL.
        let request = ending.map_or(MirrorRequest::Playlist, MirrorRequest::Continuation);
        let (view, _) = self.mirror(i, request, |view, upstream| {
            let s = self.state.lock().unwrap();
            // Finish an advertised tail before switching. A live slide can
            // lose the anchor or its date and still have the exact successor.
            let source = ending.or(s.view.as_ref())?;
            let last = ending.map(View::edge).or_else(|| s.last_played(source));
            let item = if let Some(last) = last {
                if last.sequence.is_some() && upstream.edge().sequence.is_some() {
                    let first = view
                        .window
                        .segments
                        .iter()
                        .find(|clip| clip.sequence > last.sequence)?;
                    (first.can_follow(last) && (ending.is_none() || adjacent(last, first)))
                        .then_some(first)?
                } else if view
                    .contains_segment(last, source.links.get(&last.name).map(String::as_str))
                {
                    view.window
                        .following(&last.name)
                        .filter(|next| next.can_follow(last))?
                } else {
                    // A live mirror can slide past the successor. Without sequence
                    // numbers, only dates in the same period prove a forward gap.
                    let first = &view.window.segments[0];
                    let end = last.clock? + last.duration;
                    let next = first.clock?;
                    let slid = ending.is_none() && view.window.live && next > end;
                    (first.discontinuity == last.discontinuity
                        && (Segment::same_clock(end, next) || slid))
                        .then_some(first)?
                }
            } else if s.last.is_empty() && !s.awaiting_cut {
                view.start_segment()
            } else {
                view.window.segments.first()?
            };
            drop(s);
            self.recovery_copy(
                &item.name,
                &view.links[&item.name],
                interval(view.window.target),
            )
        })?;
        Some(view)
    }

    // A fresh mirror of the same feed may supply an existing URI only when
    // its validated local identity matches the advertised sequence and timing.
    fn mirror<T>(
        &self,
        i: usize,
        request: MirrorRequest<'_>,
        validate: impl Fn(&View, &View) -> Option<T>,
    ) -> Option<(View, T)> {
        let check = matches!(request, MirrorRequest::Check(_));
        let missing = match request {
            MirrorRequest::Clip(item) | MirrorRequest::Check(item) => Some(item),
            _ => None,
        };
        // All callers hold reload. Try each mirror once per request. Only
        // remove a mirror when switching to it. Even a finished recording
        // that lacks this clip can supply a different one later.
        let (mirrors, cursor) = {
            let s = self.state.lock().unwrap();
            (s.peers[i].mirrors(), s.cursor())
        };
        let obsolete = |s: &State| match missing {
            Some(item) => s.passed(&item.name),
            None => s.cursor() != cursor,
        };
        let mut selected = None;
        for mirror in mirrors {
            // A late media request still needs its exact clip. The final
            // cursor check prevents it from redirecting future playback.
            if missing.is_none() && obsolete(&self.state.lock().unwrap()) {
                return None;
            }
            let Some((backup, url, mut loaded)) = mirror.load(self.buffer.loader.as_ref(), i)
            else {
                continue;
            };
            let mut s = self.state.lock().unwrap();
            let behind = s.active == Some(i) && !s.peers[i].prepare_mirror(&mut loaded.view);
            if behind && !check {
                s.counters.rollbacks += 1;
                if missing.is_none() {
                    continue;
                }
            }
            if let Some(old) = &s.peers[i].raw {
                // A valid end only yields to new live footage.
                if s.active == Some(i)
                    && missing.is_none()
                    && !old.window.live
                    && !loaded.view.window.live
                {
                    continue;
                }
                if behind
                    && let Some(item) = missing
                    && item.clock.is_some()
                    && (old.edge().sequence.is_none() || loaded.view.edge().sequence.is_none())
                {
                    let Some(rescue) = loaded.view.rescue_clip(old, &item.name) else {
                        continue;
                    };
                    loaded.view = rescue;
                }
            }
            let mut splice = s.splice.clone();
            let starting = s.active == Some(i)
                && s.last.is_empty()
                && matches!(request, MirrorRequest::Playlist);
            let mut current = loaded.view.window.live && !behind;
            let replacement = if let Some(switch) = &mut splice {
                let view = loaded.view.for_switch();
                let body = match switch.rewrite(&view.body) {
                    Err(_) if missing.is_some() => {
                        current = false;
                        switch.project(&view.body, &view.window)
                    }
                    result => result,
                };
                let Ok(local) = body.and_then(|body| view.rewritten(body)) else {
                    continue;
                };
                local
            } else if starting {
                // Validate and publish the same startup reserve as a normal reload.
                loaded.view.clone().startup()
            } else {
                loaded.view.clone()
            };
            if s.active == Some(i) && !behind {
                s.observe_candidate(&self.buffer, &loaded.view, &replacement);
            }
            drop(s);
            // Finish the requested media read before changing the active peer.
            // Numbers assigned during a cut are not evidence of upstream adjacency.
            let Some(result) = validate(&replacement, &loaded.view) else {
                continue;
            };
            // A current mirror may supersede an earlier rescue. The first
            // download still belongs to this clip and must expire with it.
            let prior =
                selected.replace((backup, url, loaded, splice, replacement, result, current));
            if let Some(item) = missing
                && let Some((_, _, _, _, earlier, ..)) = prior
            {
                let mut s = self.state.lock().unwrap();
                remember_link(
                    &mut s.fallback_links,
                    &item.name,
                    earlier.links[&item.name].clone(),
                );
            }
            if check || current {
                break;
            }
            if missing.is_some() {
                let s = self.state.lock().unwrap();
                if obsolete(&s) || s.peers[i].ended() {
                    break;
                }
            }
        }
        let (backup, url, loaded, splice, replacement, result, current) = selected?;
        let mut s = self.state.lock().unwrap();
        if check || obsolete(&s) || (missing.is_some() && (!current || s.peers[i].ended())) {
            // A late GET or HEAD cannot switch the live feed. Its mirror
            // download still belongs to this clip and must expire with it.
            let item = missing?;
            remember_link(
                &mut s.fallback_links,
                &item.name,
                replacement.links[&item.name].clone(),
            );
            return Some((replacement, result));
        }
        if let MirrorRequest::Continuation(end) = request
            && end.edge().name != s.last
        {
            // One proven continuation suffices. Finish the tail first and
            // leave this mirror queued for the next reload.
            drop(s);
            return Some((end.without_end().ok()?, result));
        }
        // A mirror that rescued one clip may be missing its neighbor. Retain
        // the original URLs for matching clips until their normal expiry.
        if s.active == Some(i) {
            // A successful switch commits the overlapping positions now,
            // even when it was triggered by a segment rather than a poll.
            let mut updated = s.view.clone()?;
            updated.refresh_links(&replacement, &mut s.fallback_links);
            s.observe_links(&self.buffer, &updated.links, true);
            s.view = Some(updated);
        }
        s.splice = splice;
        s.peers[i].switch_to(backup, url, loaded);
        Some((replacement, result))
    }
    pub fn playlist(self: &Arc<Self>) -> Result<String> {
        let _guard = self.reload.lock().unwrap();
        let body = self.load_playlist()?;
        // A player can still be polling during a stall. Even a cached page
        // promises its URLs for another window after this request finishes.
        self.state.lock().unwrap().last_access = Some(Instant::now());
        Ok(body)
    }

    fn load_playlist(self: &Arc<Self>) -> Result<String> {
        let (current, pending, old) = {
            let mut s = self.state.lock().unwrap();
            // Expire old media before probing or prefetching a reused URL.
            s.prune(&self.buffer);
            (s.active, s.pending, s.view.clone())
        };
        let Some(i) = current else {
            return self.startup();
        };
        let mut previous = old.context("no initial view")?;
        if pending {
            if let Ok(body) = self.handoff(i, &previous, "segment") {
                return Ok(body);
            }
            // The playlist can be healthy while its media server is down.
            let failed = {
                let s = self.state.lock().unwrap();
                previous
                    .window
                    .segments
                    .iter()
                    .find(|seg| s.failed_segments.contains(&seg.name))
            };
            if let Some(seg) = failed
                && self
                    .mirror_clip(
                        i,
                        seg,
                        &previous.links[&seg.name],
                        interval(previous.window.target),
                        true,
                    )
                    .is_some()
            {
                self.state
                    .lock()
                    .unwrap()
                    .retain_failures(|name| name != &seg.name);
            }
        }
        self.probe(None);
        let updated = match self.refresh_playlist(i, &previous) {
            Ok((mut loaded, retried)) => {
                let mut s = self.state.lock().unwrap();
                let regressed = !s.peers[i].prepare(&mut loaded.view);
                let next = if regressed {
                    s.counters.rollbacks += 1;
                    let raw = s.peers[i].raw.clone().unwrap();
                    if raw.window.live && raw.edge().name == previous.edge().name {
                        Ok(previous.clone())
                    } else {
                        s.local_view(raw)
                    }
                } else {
                    s.local_view(loaded.view.clone())
                };
                if let Ok(candidate) = &next {
                    if !regressed {
                        s.observe_candidate(&self.buffer, &loaded.view, candidate);
                        // A rejected end marker must not block the corrected live page.
                        s.peers[i].commit(loaded);
                        if retried {
                            s.counters.refresh.recovered += 1;
                        }
                    }
                } else {
                    s.counters.refresh.rewrite += 1;
                }
                next
            }
            Err(err) => {
                // The local page may still be open so the player can finish
                // the original tail. A failed reload cannot revoke its end.
                let mut s = self.state.lock().unwrap();
                match s.peers[i].raw.clone() {
                    Some(raw) if !raw.window.live => s.local_view(raw),
                    _ => Err(err),
                }
            }
        };
        let mut next = match updated {
            Ok(view) if previous.window.live && !view.window.live => {
                let cursor = self.state.lock().unwrap().cursor();
                if let Some(mirror) = self.mirror_playlist(i, Some(&view)) {
                    return Ok(self.state.lock().unwrap().publish(mirror, &self.buffer));
                } else if self.state.lock().unwrap().cursor() != cursor {
                    // A GET moved the cursor during validation. Keep the player
                    // polling until we can check the new successor.
                    return Ok(previous.player_body());
                } else if let Ok(body) = self.handoff(i, &view, "ended") {
                    return Ok(body);
                } else {
                    view
                }
            }
            Ok(view) => view,
            Err(err) => {
                if self
                    .state
                    .lock()
                    .unwrap()
                    .defer_error(i, previous.window.target, Duration::ZERO)
                {
                    return Ok(previous.player_body());
                }
                if let Ok(body) = self.handoff(i, &previous, "playlist") {
                    return Ok(body);
                }
                let Some(view) = self.mirror_playlist(i, None) else {
                    return Err(err);
                };
                view
            }
        };
        let (stalled, plan) = {
            let mut s = self.state.lock().unwrap();
            let warning = (s.peers.len() > 1 || s.peers[i].has_mirrors())
                && next.window.live
                && s.peers[i].age() >= 1.5 * next.window.target;
            let mut cut = warning;
            if warning {
                s.counters.stalls += 1;
                if s.can_retry(i, next.window.target, Duration::ZERO)
                    || next.window.following(&s.last).is_some()
                {
                    s.counters.deferred += 1;
                    cut = false;
                }
            }
            let plan = if !cut
                && s.peers.len() > 1
                && s.last == previous.edge().name
                && next.window.live
            {
                next.window.following(&s.last).map(|item| {
                    (
                        item.clone(),
                        s.plan(item, &next.links[&item.name], next.window.target),
                    )
                })
            } else {
                None
            };
            (cut, plan)
        };
        if stalled {
            if let Ok(body) = self.handoff(i, &previous, "stalled") {
                return Ok(body);
            }
            let started = !self.state.lock().unwrap().last.is_empty();
            if started && let Some(mirror) = self.mirror_playlist(i, None) {
                next = mirror;
            }
        }
        if let Some((item, plan)) = plan
            && plan.fetch(&self.buffer, None, Ok).is_err()
        {
            // A segment can be advertised before its media is available. Recheck
            // the remaining buffer after the failed read, including a retry budget.
            // Keep the published sequence, but remember withheld footage
            // even if a later reload has to switch without a fresh playlist.
            previous.held_back = next.unseen_after(&previous.edge().name);
            let defer = {
                let mut s = self.state.lock().unwrap();
                s.view.as_mut().unwrap().held_back = previous.held_back;
                s.counters.errors += 1;
                s.defer_error(i, next.window.target, plan.timeout)
            };
            if !defer && let Ok(body) = self.handoff(i, &previous, "liveEdge") {
                return Ok(body);
            }
            // The plan may have tried a standby first. A mirror must match
            // the clip advertised by the active playlist.
            if !defer
                && let Some((mirror, _)) =
                    self.mirror_clip(i, &item, &next.links[&item.name], plan.timeout, true)
            {
                if mirror.window.live && mirror.edge().sequence >= next.edge().sequence {
                    next.refresh_links(&mirror, &mut self.state.lock().unwrap().fallback_links);
                }
            } else {
                // Keep the last good page when the successor isn't playable yet.
                self.state
                    .lock()
                    .unwrap()
                    .retain_downloads(&self.buffer, &[&previous.links[&previous.edge().name]]);
                return Ok(previous.player_body());
            }
        }
        let mut s = self.state.lock().unwrap();
        // Refreshing a playlist does not repair its media. Keep failed clips
        // still advertised, including failures reported during this reload.
        s.retain_failures(|name| next.links.contains_key(name));
        // Retention must see both owners when this very reload reuses a URL.
        let body = s.publish(next, &self.buffer);
        let next = s.view.as_ref().unwrap();
        if let Some(item) = next.window.following(&s.last) {
            let plan = s.plan(item, &next.links[&item.name], next.window.target);
            s.retain_downloads(
                &self.buffer,
                &[&next.links[&s.last], &plan.url, &next.links[&item.name]],
            );
            s.prefetch(&self.buffer, &plan);
        }
        Ok(body)
    }
    pub fn segment(self: &Arc<Self>, name: &str) -> Result<Bytes> {
        self.read_segment(name, true)
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn segment_head(self: &Arc<Self>, name: &str) -> Result<Bytes> {
        self.read_segment(name, false)
    }

    fn check_response(
        &self,
        name: &str,
        request: Option<&ReadRequest>,
        deliver: bool,
        clip: Clip,
    ) -> Result<HashedClip> {
        // Compare raw bytes before retiming. A length check can verify a
        // prior delivery but must not pick the content of the first GET.
        let copy = HashedClip {
            digest: Sha256::digest(&clip.bytes).into(),
            clip,
        };
        self.validate_copy(name, request, deliver, &copy)?;
        Ok(copy)
    }

    fn validate_copy(
        &self,
        name: &str,
        request: Option<&ReadRequest>,
        deliver: bool,
        copy: &HashedClip,
    ) -> Result<()> {
        let clip = &copy.clip;
        let digest = copy.digest;
        let mut s = self.state.lock().unwrap();
        let expired = request.filter(|r| r.lifetime.expired.load(Ordering::Relaxed));
        // An aligned mirror may encode or packetize the same video differently.
        // Only a URL that lost its binding needs proof from the original bytes.
        let valid = if let Some(read) = expired {
            s.late_reads.iter().any(|link| {
                link.url == clip.url
                    && link.since <= read.generation
                    && std::ptr::eq(link.lifetime.as_ptr(), Arc::as_ptr(&read.lifetime))
            }) || read.lifetime.expected.lock().unwrap().contains(&digest)
        } else {
            s.accepts_copy(name, clip, request, || digest)
        };
        if !valid {
            bail!("retired clip URL was reassigned")
        }
        if deliver {
            if let Some(read) = expired {
                read.lifetime.expected.lock().unwrap().insert(digest);
            } else {
                s.served.entry(name.into()).or_default().insert(digest);
            }
        }
        Ok(())
    }

    fn read_segment(self: &Arc<Self>, name: &str, deliver: bool) -> Result<Bytes> {
        let (i, original, item, plan, edited, request) = {
            let mut s = self.state.lock().unwrap();
            s.prune(&self.buffer);
            let view = s.view.as_ref().context("no playlist")?;
            let edited = s.edits.get(name).cloned();
            let Some(item) = view.window.get(name).cloned() else {
                if let Some((url, _)) = s.retired.get(name) {
                    let plan = s.link_plan(name, url, None, SOCKET_TIMEOUT / 2, SOCKET_TIMEOUT);
                    let request = s.begin_read(&self.buffer, &plan, deliver);
                    let cached = self.buffer.cached(name);
                    drop(s);
                    let validate = |clip| {
                        self.check_response(name, Some(&request), deliver, clip)
                            .map(|copy| copy.clip)
                    };
                    let result = match edited {
                        Some(clip) => validate(clip),
                        None => cached
                            .into_iter()
                            .find_map(|clip| validate(clip).ok())
                            .map_or_else(
                                || {
                                    plan.fetch(
                                        &self.buffer,
                                        Some(&request.lifetime.expired),
                                        validate,
                                    )
                                },
                                Ok,
                            ),
                    };
                    if !deliver {
                        return Ok(result?.bytes);
                    }
                    let replay = self
                        .state
                        .lock()
                        .unwrap()
                        .finish_read(None, name, result.as_ref().ok())
                        .unwrap();
                    return Ok(shifted(&result?.bytes, replay).0);
                }
                s.counters.missed += 1;
                bail!("unknown segment")
            };
            let i = s.active.context("no source")?;
            let original = view.links[name].clone();
            let live = view.window.live;
            let target = view.window.target;
            let mut plan = s.plan(&item, &original, target);
            if s.peers.len() == 1 || s.peers[i].ended() || !live || s.last.is_empty() {
                plan.timeout = SOCKET_TIMEOUT;
            }
            let request = s.begin_read(&self.buffer, &plan, deliver);
            (i, original, item, plan, edited, request)
        };
        let validate = |clip| {
            self.check_response(name, Some(&request), deliver, clip)
                .map(|copy| copy.clip)
        };
        let result = edited
            .map_or_else(
                || plan.fetch(&self.buffer, Some(&request.lifetime.expired), validate),
                validate,
            )
            .or_else(|err| {
                self.recover_segment(i, &item, &original, plan.timeout, deliver)
                    .ok_or(err)
            });
        // A HEAD response needs the length but sends no footage.
        if !deliver {
            return Ok(result?.bytes);
        }
        let mut s = self.state.lock().unwrap();
        let replay = s.finish_read(Some(i), name, result.as_ref().ok());
        let clip = result?;
        if let Some(replay) = replay {
            drop(s);
            return Ok(shifted(&clip.bytes, replay).0);
        }
        if let Some(span) = s.through_cursor(name) {
            let projected = s.next_pts.map(|pts| span.iter().fold(pts, rewind));
            let pts = timing::first_video(&clip.bytes);
            let (output, shift) = shifted(&clip.bytes, s.replay_shift(name, projected, pts));
            s.record_late_timing(name, pts, shift);
            s.used.insert(name.into());
            s.counters.delivered += clip.bytes.len() as u64;
            return Ok(output);
        }
        let view = s.view.clone().unwrap();
        let output = s.deliver(&item, &view, &clip);
        let ahead = view
            .window
            .following(name)
            .map(|n| s.plan(n, &view.links[&n.name], view.window.target));
        let mut keep = vec![&*view.links[name], &clip.url];
        if let Some(p) = &ahead {
            keep.push(&p.url);
        }
        s.retain_downloads(&self.buffer, &keep);
        if let Some(p) = ahead {
            s.prefetch(&self.buffer, &p);
        }
        let compare = view.window.live && !s.edits.contains_key(name);
        drop(s);
        if compare {
            let reference = (clip.url == view.links[name]).then_some(clip.bytes);
            self.probe(Some((view, item, reference)));
        }
        Ok(output)
    }

    // Reload is locked during discovery. Reject a recycled copy before it
    // can end the mirror search, but only record delivery for the winner.
    fn recovery_copy(&self, name: &str, url: &str, timeout: Duration) -> Option<HashedClip> {
        self.state
            .lock()
            .unwrap()
            .reuse_download(&self.buffer, name, url);
        self.buffer
            .fetch_for(name, None, url, None, timeout, |clip| {
                self.check_response(name, None, false, clip)
            })
            .ok()
    }

    fn recover_segment(
        &self,
        i: usize,
        item: &Segment,
        original: &str,
        timeout: Duration,
        deliver: bool,
    ) -> Option<Clip> {
        let name = item.name.as_str();
        {
            let mut s = self.state.lock().unwrap();
            if s.active != Some(i) {
                return None;
            }
            if deliver
                && s.peers.len() > 1
                && !s.peers[i].ended()
                && s.view.as_ref()?.window.live
                && !s.last.is_empty()
                && !s.passed(name)
            {
                // Let a playlist reload switch feeds without waiting for mirror discovery.
                s.segment_failed(i, name);
                return None;
            }
        }
        let _guard = self.reload.lock().unwrap();
        // Another segment may have switched mirrors while we waited.
        let current = {
            let s = self.state.lock().unwrap();
            if s.active != Some(i) {
                return None;
            }
            s.view.as_ref()?.links.get(name)?.clone()
        };
        // A recovery starts under the reload lock, after the failed plan.
        // Validate and record its winner here, not against that older plan.
        let mut recovered = None;
        if current != original {
            recovered = self.recovery_copy(name, &current, timeout);
        }
        let winner = recovered.or_else(|| {
            self.mirror_clip(i, item, original, timeout, deliver)
                .map(|(_, copy)| copy)
        });
        if let Some(copy) = winner {
            self.validate_copy(name, None, deliver, &copy).ok()?;
            return Some(copy.clip);
        }
        if deliver {
            self.state.lock().unwrap().segment_failed(i, name);
        }
        None
    }
    fn mirror_clip(
        &self,
        i: usize,
        item: &Segment,
        original: &str,
        timeout: Duration,
        deliver: bool,
    ) -> Option<(View, HashedClip)> {
        let request = if deliver {
            MirrorRequest::Clip(item)
        } else {
            MirrorRequest::Check(item)
        };
        self.mirror(i, request, |view, _| {
            // Compare in the player's timeline. An isolated unnumbered
            // rescue still needs matching dates on both sides.
            if !view.contains_segment(item, item.sequence.is_some().then_some(original)) {
                return None;
            }
            // A trailing mirror can prove this position without supplying
            // a current playlist. Observe it before the download can race a retry.
            let link = &view.links[&item.name];
            self.state
                .lock()
                .unwrap()
                .observe_links(&self.buffer, [(&item.name, link)], false);
            self.recovery_copy(&item.name, link, timeout)
        })
    }
    fn probe(self: &Arc<Self>, reference: Option<ProbeReference>) {
        let mut s = self.state.lock().unwrap();
        if s.probing || s.last.is_empty() {
            return;
        }
        let playing = s
            .view
            .as_ref()
            .and_then(|view| s.last_played(view).map(|last| (view, last)));
        let Some((i, peer)) = s
            .peers
            .iter()
            .enumerate()
            .filter(|(i, p)| {
                // If the anchor slid out, leave the next probe for a new
                // comparison on the segment GET, within the sample budget.
                if Some(*i) == s.active
                    || reference.is_none()
                        && !playing.is_some_and(|(view, last)| {
                            p.matching_clip(view, last, Match::Clip).is_some()
                        })
                {
                    return false;
                }
                let interval = p.raw.as_ref().map_or(0.0, |v| {
                    v.window.target * if reference.is_some() { 1.0 } else { 0.5 }
                });
                p.checked
                    .is_none_or(|t| t.elapsed().as_secs_f64() >= interval)
            })
            .min_by_key(|(_, p)| (p.checked, p.failures))
        else {
            return;
        };
        let url = peer.url.clone();
        let generation = s.generation;
        s.probing = true;
        let this = self.clone();
        thread::spawn(move || {
            let result = Loaded::load(this.buffer.loader.as_ref(), &url, i);
            let mut s = this.state.lock().unwrap();
            s.probing = false;
            if generation != s.generation || !s.update_standby(i, result) {
                return;
            }
            let Some((main, item, Some(data))) = reference else {
                return;
            };
            let peer = &s.peers[i];
            if !peer.healthy() {
                return;
            }
            let Some((sample, alternate)) = peer.comparison_clip(&main, &item) else {
                return;
            };
            let primary = &main.links[&item.name];
            let same = primary == alternate;
            let credit = (s.counters.delivered / 188 * 4).saturating_sub(s.counters.sampled);
            let expected = if peer.expected != 0 {
                peer.expected
            } else {
                (data.len() as f64 * sample.duration / item.duration).round() as u64
            };
            // Only defer a download for a standby that can sample this clip.
            if !same
                && (credit < expected
                    || s.peers.iter().enumerate().any(|(j, p)| {
                        Some(j) != s.active
                            && p.sampled < peer.sampled
                            && p.healthy()
                            && p.comparison_clip(&main, &item)
                                .is_some_and(|(_, url)| url != primary)
                    }))
            {
                return;
            }
            let (sample, alternate) = (sample.clone(), alternate.to_owned());
            s.peers[i].sampled = Some(Instant::now());
            s.probing = true;
            s.sample_reserved = if same { 0 } else { credit };
            drop(s);
            let started = Instant::now();
            let mut spent = 0;
            let mut size = expected;
            let mut transit = None;
            let evidence = if same {
                Some(alignment::identify(&item, &data, &sample, &data))
            } else {
                match this.buffer.loader.read(
                    &alternate,
                    &AtomicBool::new(false),
                    Some(usize::try_from(credit).unwrap_or(usize::MAX)),
                ) {
                    Ok(raw) => {
                        spent = raw.len() as u64;
                        size = spent;
                        transit = Some(started.elapsed().as_secs_f64());
                        media::transport_stream(raw)
                            .ok()
                            .map(|bytes| alignment::identify(&item, &data, &sample, &bytes))
                    }
                    Err(err) => {
                        // Charge uncertain partial reads conservatively.
                        if let Some(limit) = err.downcast_ref::<SampleSize>() {
                            spent = limit.spent;
                            size = limit.required;
                        } else {
                            spent = credit;
                        }
                        None
                    }
                }
            };
            let mut s = this.state.lock().unwrap();
            s.sample_reserved = 0;
            s.counters.sampled += spent;
            if generation == s.generation
                && s.view
                    .as_ref()
                    .is_some_and(|v| v.links.contains_key(&item.name))
                && s.peers[i]
                    .raw
                    .as_ref()
                    .is_some_and(|v| v.links.contains_key(&sample.name))
            {
                let peer = &mut s.peers[i];
                peer.expected = size;
                if let Some(t) = transit {
                    peer.transfer = t;
                }
                if evidence.is_some() {
                    peer.evidence = evidence;
                }
            }
            s.probing = false;
        });
    }

    // The player must not wait for a match when it has run out of video.
    // One analysis at a time. A result after the deadline has no path to state.
    fn align_cut(&self, clip: &Clip, duration: f64) -> (&'static str, Option<splice::Trim>) {
        let (outgoing, until) = {
            let s = self.state.lock().unwrap();
            let (Some(bytes), Some(until)) = (&s.last_media, s.play_until) else {
                return ("noReference", None);
            };
            (bytes.clone(), until)
        };
        if Instant::now() >= until {
            return ("noBuffer", None);
        }
        // The Android build has no overlap trimmer to run on a worker thread.
        if cfg!(target_os = "android") {
            return ("unconfirmed", None);
        }
        let incoming = clip.bytes.clone();
        let gate = self.aligning.clone();
        let (tx, rx) = mpsc::channel();
        if thread::Builder::new()
            .spawn(move || {
                let Ok(_guard) = gate.try_lock() else { return };
                let _ = tx.send(splice::trim(&outgoing, &incoming, duration, until));
            })
            .is_err()
        {
            return ("unavailable", None);
        }
        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Some(trim)) if Instant::now() < until => ("trimmed", Some(trim)),
            Ok(None) => ("unconfirmed", None),
            Err(mpsc::RecvTimeoutError::Disconnected) => ("unavailable", None),
            _ => ("deadline", None),
        }
    }

    fn handoff(&self, from: usize, old: &View, cause: &'static str) -> Result<String> {
        // An end marker is valid unless another feed can continue exactly
        // where playback stopped. Never make an emergency cut past it.
        let ending = cause == "ended";
        let next_clip = |last: Option<&Segment>, awaiting_cut: bool| {
            if ending {
                (successor(old.edge()), Match::Successor)
            } else {
                next_live_clip(old, last, awaiting_cut)
            }
        };
        let mut order: Vec<usize>;
        let mut ready = HashMap::new();
        {
            let s = self.state.lock().unwrap();
            // A failed read in the final clips can be retried. It cannot
            // authorize an emergency cut past a known ending.
            if !ending && s.peers[from].ended() {
                bail!("only an exact continuation can replace an ending");
            }
            order = (0..s.peers.len())
                .filter(|&i| i != from && (!ending || s.peers[i].verified()))
                .collect();
            order.sort_by(|&a, &b| {
                let rank = |p: &Peer| {
                    (
                        !p.healthy(),
                        !p.verified(),
                        p.evidence.as_ref().is_none_or(|e| e.kind != "delayed"),
                        p.failures,
                    )
                };
                rank(&s.peers[a])
                    .cmp(&rank(&s.peers[b]))
                    .then_with(|| s.peers[b].headroom().total_cmp(&s.peers[a].headroom()))
            });
            // A known exact successor can go straight to validation even when
            // an unrelated playlist would have answered the network race first.
            let (after, mode) = next_clip(s.last_played(old), s.awaiting_cut);
            for &idx in &order {
                let peer = &s.peers[idx];
                if let (Some(view), Some(checked)) = (&peer.raw, peer.checked)
                    && peer.healthy()
                    && checked.elapsed().as_secs_f64() < view.window.target / 2.0
                    && peer.matching_clip(old, &after, mode).is_some()
                {
                    ready.insert(idx, None);
                }
            }
        }
        let (cached, probe): (Vec<_>, Vec<_>) =
            order.iter().copied().partition(|i| ready.contains_key(i));
        let (tx, rx) = mpsc::channel();
        self.race(&probe, tx.clone());
        let mut refresh = (!cached.is_empty()).then_some(tx);
        // Only resolve standby mirrors once the ordinary candidates have
        // failed. They must pass the same cut and media checks as a primary.
        let mut mirrors = order.iter().flat_map(|&i| {
            let options = self.state.lock().unwrap().peers[i].mirrors();
            options.map(move |m| (i, m))
        });
        loop {
            let mut mirror = None;
            if ready.is_empty() {
                // An expired cached URL needs a playlist refresh. Race it
                // against probes already in flight instead of waiting on them.
                if let Some(tx) = refresh.take() {
                    self.race(&cached, tx);
                }
                if let Ok((i, result)) = rx.recv() {
                    ready.insert(i, Some(result));
                } else {
                    let Some((i, option)) = mirrors.next() else {
                        break;
                    };
                    mirror = option.load(self.buffer.loader.as_ref(), i);
                    if mirror.is_none() {
                        continue;
                    }
                    ready.insert(i, None);
                }
            }
            ready.extend(rx.try_iter().map(|(i, r)| (i, Some(r))));
            for &j in &order {
                let Some(result) = ready.remove(&j) else {
                    continue;
                };
                let (raw, proof, last, bound, awaiting_cut, next_pts, shift, floor, cursor) = {
                    let mut s = self.state.lock().unwrap();
                    if let Some(result) = result
                        && !s.update_standby(j, result)
                    {
                        continue;
                    }
                    let last = s.last_played(old).cloned();
                    let mut candidate;
                    let p = if let Some((_, _, loaded)) = &mut mirror {
                        s.counters.standby += loaded.bytes;
                        if !s.peers[j].prepare_mirror(&mut loaded.view) {
                            s.counters.rollbacks += 1;
                            continue;
                        }
                        candidate = s.peers[j].clone();
                        candidate.commit(loaded.clone());
                        &candidate
                    } else {
                        &s.peers[j]
                    };
                    let fresh = p.raw.as_ref().unwrap();
                    if !fresh.window.live {
                        continue;
                    }
                    let ended = last
                        .as_ref()
                        .zip(p.evidence.as_ref())
                        .is_some_and(|(last, e)| {
                            e.locate_in(&old.window.segments, last, &fresh.window, Match::Clip)
                                == Some(fresh.edge())
                        });
                    if ended
                        || p.age() >= 1.5 * fresh.window.target
                        || p.departed.is_some_and(|n| fresh.edge_number() <= n)
                    {
                        s.counters.repeats += 1;
                        continue;
                    }
                    (
                        fresh.clone(),
                        p.evidence.clone(),
                        last,
                        s.delivered_until,
                        s.awaiting_cut,
                        s.next_pts,
                        s.shift,
                        s.peers[j].departed,
                        s.cursor(),
                    )
                };
                let fresh = raw.for_switch();
                let (after, mode) = next_clip(last.as_ref(), awaiting_cut);
                let mut start = proof
                    .as_ref()
                    .and_then(|e| e.locate_in(&old.window.segments, &after, &fresh.window, mode));
                // The end marker can arrive with unplayed clips. If a matching
                // feed extends beyond them, let the player finish the original
                // tail before validating the new clip against its final PTS.
                if ending && last.as_ref() != Some(old.edge()) {
                    if start.and_then(|segment| segment.sequence) > floor {
                        let pending = old.without_end()?;
                        return Ok(self.state.lock().unwrap().publish(pending, &self.buffer));
                    }
                    continue;
                }
                let mut seamless =
                    start.is_some() && last.as_ref() == Some(old.edge()) && next_pts.is_some();
                if ending && !seamless {
                    continue;
                }
                start = start.or_else(|| {
                    proof.as_ref()?.locate_in(
                        &old.window.segments,
                        &after,
                        &fresh.window,
                        Match::Cut,
                    )
                });
                if start.is_none() && (last.is_some() || awaiting_cut) {
                    // The next unseen action starts at the end of the last delivery.
                    // Count withheld clips as well as the visible tail.
                    let unseen = old.unseen_after(last.as_ref().map_or("", |s| &s.name));
                    start = cut_position(&after, proof.as_ref(), &fresh.window, unseen, bound);
                    if start.is_none() {
                        // Passing None to Switch::new would start from an older
                        // part of the window, concealing a replay behind new PTS.
                        self.state.lock().unwrap().counters.repeats += 1;
                        continue;
                    }
                }
                if let Some(n) = floor
                    && start.and_then(|s| s.sequence) <= Some(n)
                {
                    start = fresh.window.segments.iter().find(|s| s.sequence > Some(n));
                    seamless = false;
                }
                // A handoff changes the local filenames, not necessarily the
                // footage. Only full clip matches can carry a position across
                // feeds; an approximate cut is not evidence of identity.
                let mut prior_names = HashMap::new();
                if let Some(proof) = &proof {
                    for item in &old.window.segments {
                        if let Some(next) =
                            proof.locate_in(&old.window.segments, item, &fresh.window, Match::Clip)
                        {
                            prior_names.insert(&next.name, &item.name);
                        }
                    }
                }
                let previous = old.for_switch();
                let project =
                    |cut: &Switch| fresh.rewritten(cut.project(&fresh.body, &fresh.window)?);
                let attempt = || -> Result<(Switch, View, Clip)> {
                    let mut switch =
                        Switch::new(Some(&previous.window), &fresh.window, start, seamless)?;
                    let mut local = project(&switch)?;
                    let name = &local.window.segments[0].name;
                    let known = prior_names.get(name).and_then(|&prior| {
                        let mut s = self.state.lock().unwrap();
                        if s.edits.contains_key(prior) || s.edits.contains_key(name) {
                            return None;
                        }
                        // Observe moves before the first fetch can supply its own
                        // proof. Use the old names for aligned positions until
                        // publication, so a rename is not mistaken for a move.
                        let links = local.links.iter().map(|(item, url)| {
                            (prior_names.get(item).copied().unwrap_or(item), url)
                        });
                        s.observe_links(&self.buffer, links, false);
                        s.share_download(&self.buffer, prior, name, &local.links[name]);
                        Some(prior)
                    });
                    // A stale feed can still advertise an address that moved.
                    // Check the old position before the switch publishes a new name.
                    let clip = self.buffer.fetch_for(
                        name,
                        None,
                        &local.links[name],
                        None,
                        interval(fresh.window.target),
                        |clip| {
                            if let Some(known) = known
                                && !self.state.lock().unwrap().accepts_download(known, &clip)
                            {
                                bail!("reassigned handoff URL")
                            }
                            Ok(clip)
                        },
                    )?;
                    if seamless
                        && !next_pts.is_some_and(|pts| timing::continues(&clip.bytes, shift, pts))
                    {
                        switch = Switch::new(Some(&previous.window), &fresh.window, start, false)?;
                        local = project(&switch)?;
                    }
                    Ok((switch, local, clip))
                };
                let Ok((mut switch, mut local, mut clip)) = attempt() else {
                    self.state.lock().unwrap().peers[j].failures += 1;
                    continue;
                };
                let seamless = switch.seamless;
                if ending && !seamless {
                    continue;
                }
                let (mut alignment, trim) = if seamless {
                    ("seamless", None)
                } else {
                    self.align_cut(&clip, local.window.segments[0].duration)
                };
                let mut removed = None;
                if let Some(trim) = trim {
                    // Publish the new bytes and shortened playlist together.
                    // Any failed transformation leaves the original cut intact.
                    let mut candidate = switch.clone();
                    let adjusted = candidate
                        .trim_start(trim.seconds)
                        .and_then(|_| project(&candidate));
                    if let Ok(view) = adjusted {
                        clip.bytes = trim.bytes;
                        removed = Some(trim.seconds);
                        local = view;
                        switch = candidate;
                    } else {
                        alignment = "invalidCut";
                    }
                }
                let mut s = self.state.lock().unwrap();
                // A segment could finish while we validated the replacement.
                // Its successor and decoder timestamp must be planned again.
                if cursor != s.cursor() || (cause == "segment" && !s.pending) {
                    return Ok(s.view.as_ref().context("no published view")?.player_body());
                }
                // A later cut can return to clips advertised but never delivered.
                // Compare raw source sequences, even after a previous splice.
                let delivered = last.as_ref().and_then(|item| {
                    item.sequence
                        .or_else(|| previous.window.get(&item.name)?.sequence)
                        // An unnumbered predecessor has slid out. None of
                        // the clips in the current window were delivered.
                        .or_else(|| previous.window.segments[0].sequence?.checked_sub(1))
                });
                s.peers[from].departed = match delivered {
                    Some(n) => s
                        .splice
                        .as_ref()
                        .map_or(Some(n), |cut| cut.source_sequence(n)),
                    None => s.peers[from].raw.as_ref().map(View::edge_number),
                };
                if let Some((backup, url, loaded)) = mirror.take() {
                    s.peers[j].switch_to(backup, url, loaded);
                }
                s.peers[j].departed = None;
                s.active = Some(j);
                s.splice = Some(switch);
                s.counters.alignment = Some(alignment.into());
                s.counters.last_trim = removed;
                if removed.is_some() {
                    s.counters.overlap_trims += 1;
                    s.edits.insert(local.window.segments[0].name.clone(), clip);
                }
                s.counters.cause = Some(cause.into());
                s.counters.switched_at = Some(Instant::now());
                s.counters.switched_from = Some(from + 1);
                s.counters.tail_seconds = Some(
                    local
                        .window
                        .segments
                        .iter()
                        .skip(1)
                        .map(|s| s.duration)
                        .sum(),
                );
                s.counters.shortfall = None;
                s.counters.gap = None;
                s.last_media = None;
                s.clear_failures();
                s.preferred = None;
                for peer in &mut s.peers {
                    peer.evidence = None;
                    peer.sampled = None;
                }
                if seamless {
                    s.counters.seamless += 1;
                } else {
                    s.counters.emergency += 1;
                }
                // A verified position may get an earlier link back on a
                // later reload. Retain its history, not its download choices.
                // Zip the suffix from the end: a trim renames the first clip.
                let mut stale = HashSet::new();
                let mut aliases = Vec::new();
                for (item, source) in local
                    .window
                    .segments
                    .iter()
                    .rev()
                    .zip(fresh.window.segments.iter().rev())
                {
                    let Some(&prior) = prior_names.get(&source.name) else {
                        continue;
                    };
                    // A standby can be behind the active source. Reusing a
                    // proven copy at this position does not restore its URL.
                    if s.reassigned
                        .get(prior)
                        .is_some_and(|urls| urls.contains(&local.links[&item.name]))
                    {
                        stale.insert(&item.name);
                    }
                    if prior == &item.name {
                        continue;
                    }
                    if !s.edits.contains_key(prior) && !s.edits.contains_key(&item.name) {
                        s.match_position(prior, &item.name);
                        aliases.push((prior, &item.name));
                    }
                    let links: HashSet<_> =
                        s.known_links(prior, &old.links[prior]).cloned().collect();
                    s.prior_links
                        .entry(item.name.clone())
                        .or_default()
                        .extend(links);
                }
                // Other bindings, including a returning feed's original
                // local names, follow normal publication rules.
                let current = local.links.iter().filter(|(name, _)| !stale.contains(name));
                s.observe_links(&self.buffer, current, true);
                // The incoming page itself can move an address. Only now
                // do the old names have the final displacements and proofs.
                for (prior, name) in aliases {
                    s.inherit_history(prior, name);
                }
                let body = s.publish_observed(local);
                let local = s.view.as_ref().unwrap();
                s.retain_downloads(
                    &self.buffer,
                    &[&local.links[&local.window.segments[0].name]],
                );
                // Keep the last delivered time across switches until a new
                // clip actually reaches the player.
                s.advance_timeline();
                s.last.clear();
                s.predecessor = None;
                s.awaiting_cut = s.last_delivery.is_some();
                return Ok(body);
            }
        }
        bail!("no advancing source")
    }
}

fn next_live_clip(old: &View, last: Option<&Segment>, awaiting_cut: bool) -> (Segment, Match) {
    if awaiting_cut {
        // A second failure before the first GET must not replay an
        // earlier broadcast behind a fresh local timestamp.
        (old.window.segments[0].clone(), Match::Clip)
    } else {
        (
            successor(last.unwrap_or_else(|| old.edge())),
            Match::Successor,
        )
    }
}

fn successor(anchor: &Segment) -> Segment {
    Segment {
        name: String::new(),
        duration: anchor.duration,
        clock: anchor.clock.map(|c| c + anchor.duration),
        sequence: anchor.sequence.and_then(|n| n.checked_add(1)),
        discontinuity: anchor.discontinuity,
    }
}

fn cut_position<'a>(
    after: &Segment,
    proof: Option<&Evidence>,
    window: &'a Window,
    unseen: f64,
    delivered_until: Option<f64>,
) -> Option<&'a Segment> {
    let projected = proof
        .filter(|e| {
            window
                .segments
                .last()
                .is_some_and(|s| s.discontinuity == e.alternate.discontinuity)
        })
        .and_then(|e| e.project(after, Match::Cut));
    let when = match projected {
        Some(Position::Sequence(n))
            if window
                .segments
                .iter()
                .all(|s| s.sequence.is_some_and(|seq| i128::from(seq) != n)) =>
        {
            // Only consult a projection outside this window. Inside it,
            // locate_in already rejected the projected clip as unreliable.
            return window
                .segments
                .iter()
                .find(|s| s.sequence.is_some_and(|seq| i128::from(seq) >= n));
        }
        Some(Position::Clock(t)) => Some(t),
        _ => after.clock,
    };
    if let Some(when) = when {
        // Earlier periods can lack dates. If the live edge is dated and
        // known times are ordered, skip clips that have already played.
        if window.segments.last()?.clock.is_some()
            && window
                .segments
                .iter()
                .filter_map(|s| s.clock)
                .is_sorted_by(|a, b| a < b)
        {
            return window.segments.iter().find(|s| s.ends_after(when));
        }
        if let Some(item) = window.at_cut(when) {
            return Some(item);
        }
    }
    // Without shared timing, preserve the distance to the live edge. Applying
    // the initial buffering rule again here would replay already delivered action.
    // Use the same millisecond precision as the program-date comparison above.
    let mut offered = 0.0;
    let candidate = window
        .segments
        .iter()
        .rev()
        .find(|s| {
            offered += s.duration;
            ((offered - unseen) * 1000.0).round() >= 0.0
        })
        .or_else(|| window.segments.first())?;
    // An estimate based on distance from live cannot override a known replay.
    if let Some(bound) = delivered_until
        && candidate.clock.is_some()
        && !candidate.ends_after(bound)
    {
        return window
            .segments
            .iter()
            .find(|s| s.sequence > candidate.sequence && s.ends_after(bound));
    }
    Some(candidate)
}
