//! One validated media rendition and its mapping between local and upstream names.
use crate::{
    buffer::Loader,
    media,
    timeline::{self, Segment, Window},
};
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::HashMap,
    time::{Duration, Instant},
};

pub(crate) fn interval(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds.max(0.0)).unwrap_or(crate::catalog::SOCKET_TIMEOUT)
}
#[derive(Clone, Debug)]
#[cfg_attr(feature = "desktop", derive(serde::Serialize, serde::Deserialize))]
pub(crate) struct View {
    pub body: String,
    pub links: HashMap<String, String>,
    pub window: Window,
    // Keep inferred HLS numbers out of upstream matching and alignment.
    #[cfg_attr(feature = "desktop", serde(default))]
    inferred_base: u64,
    // A numbered mirror can take over a player timeline that started without numbers.
    #[cfg_attr(feature = "desktop", serde(default))]
    upstream_base: Option<u64>,
    // A lower bound for replay checks only. It cannot align two broadcasts.
    #[cfg_attr(feature = "desktop", serde(default))]
    earliest_end: Option<f64>,
    // Dates for identifying unnumbered clips when the tag drops out.
    // They do not authorize a rescue or alignment with another feed.
    #[cfg_attr(feature = "desktop", serde(default))]
    previous_dates: HashMap<String, f64>,
    pub held_back: f64,
}

struct Placement {
    base: u64,
    overlap: usize,
    skip: usize,
}
#[derive(Clone)]
pub(crate) struct Loaded {
    pub view: View,
    pub bytes: u64,
    pub elapsed: f64,
}
impl Loaded {
    pub fn load(
        loader: &dyn Loader,
        source: &crate::provider::PlaylistUrl,
        source_index: usize,
    ) -> Result<Self> {
        let began = Instant::now();
        let mut base = source.address.clone();
        let mut bytes = 0;
        // One master and one media playlist at most. Preserve upstream order.
        for master in [true, false] {
            let data = match &source.reader {
                Some(reader) => reader.read(&base, master)?,
                None => loader.playlist(&base)?,
            };
            bytes += data.len() as u64;
            // A signed URL can rotate when the same broadcast moves to another mirror.
            let (body, links) = media::playlist(&data, &base, &source_index.to_string())?;
            if let Some(window) = timeline::parse(&body)? {
                return Ok(Self {
                    view: View {
                        body,
                        links,
                        window,
                        inferred_base: 0,
                        upstream_base: None,
                        earliest_end: None,
                        previous_dates: HashMap::new(),
                        held_back: 0.0,
                    },
                    bytes,
                    elapsed: began.elapsed().as_secs_f64(),
                });
            }
            if !master {
                break;
            }
            let first = body
                .lines()
                .find_map(|line| links.get(line))
                .context("missing rendition")?;
            base = first.clone();
        }
        bail!("nested master")
    }
}
impl View {
    pub fn player_body(&self) -> String {
        let mut body = self.body.clone();
        if self.edge().sequence.is_none() {
            self.number_body(&mut body);
        }
        body
    }

    fn number_body(&self, body: &mut String) {
        body.insert_str(
            "#EXTM3U\n".len(),
            &format!("#EXT-X-MEDIA-SEQUENCE:{}\n", self.inferred_base),
        );
    }

    // A cut uses the same numbers for window selection and playlist rewriting.
    pub fn for_switch(&self) -> Cow<'_, Self> {
        if self.edge().sequence.is_some() {
            return Cow::Borrowed(self);
        }
        let mut view = self.clone();
        self.number_body(&mut view.body);
        for (i, clip) in view.window.segments.iter_mut().enumerate() {
            clip.sequence = Some(self.inferred_base + i as u64);
        }
        Cow::Owned(view)
    }

    pub fn edge_number(&self) -> u64 {
        self.edge()
            .sequence
            .unwrap_or_else(|| self.inferred_base + (self.window.segments.len() - 1) as u64)
    }

    pub fn edge(&self) -> &Segment {
        self.window.segments.last().expect("validated media")
    }
    pub(crate) fn start_segment(&self) -> &Segment {
        let segments = &self.window.segments;
        if self.window.live {
            &segments[segments.len().saturating_sub(3)]
        } else {
            &segments[0]
        }
    }

    pub(crate) fn without_end(&self) -> Result<Self> {
        let body = self
            .body
            .split_inclusive('\n')
            // A VOD playlist also tells the player it need not poll again.
            .filter(|line| !matches!(line.trim(), "#EXT-X-ENDLIST" | "#EXT-X-PLAYLIST-TYPE:VOD"))
            .collect();
        self.rewritten(body)
    }
    fn filter_links(&mut self) {
        self.links.retain(|k, _| self.window.get(k).is_some());
        self.previous_dates
            .retain(|k, _| self.links.contains_key(k));
    }
    pub fn startup(mut self) -> Self {
        // mpv starts three segments from live. Keep at least three target durations
        // of published history while reserving the difference behind the edge.
        let reserve = 3.0 * self.window.target;
        let segments = &mut self.window.segments;
        if !self.window.live || segments.len() <= 3 {
            return self;
        }
        let mut visible: f64 = segments.iter().map(|s| s.duration).sum();
        let mut available: f64 = segments.iter().rev().take(3).map(|s| s.duration).sum();
        while segments.len() > 3
            && available < reserve
            && visible - segments.last().unwrap().duration >= reserve
        {
            let dropped = segments.pop().unwrap();
            let hidden = dropped.duration;
            self.earliest_end = self
                .earliest_end
                .filter(|_| dropped.discontinuity == segments.last().unwrap().discontinuity)
                .map(|end| end - hidden);
            self.held_back += hidden;
            visible -= hidden;
            available += segments[segments.len() - 3].duration;
        }
        if self.held_back > 0.0 {
            // A URL can occur more than once when the origin omits media sequences.
            let mut remaining = segments.len();
            let mut end = 0;
            for line in self.body.split_inclusive('\n') {
                end += line.len();
                if !line.starts_with('#') {
                    remaining -= 1;
                    if remaining == 0 {
                        break;
                    }
                }
            }
            self.body.truncate(end);
            self.filter_links();
        }
        self
    }
    fn edge_end(&self) -> Option<f64> {
        let edge = self.edge();
        edge.clock
            .map(|start| start + edge.duration)
            .or(self.earliest_end)
    }

    // Work back from the live edge only within the same encoder period.
    pub(crate) fn delivered_until(&self, index: usize) -> Option<f64> {
        let clip = &self.window.segments[index];
        if let Some(start) = clip.clock {
            return Some(start + clip.duration);
        }
        let end = self.edge_end()?;
        (clip.discontinuity == self.edge().discontinuity).then(|| {
            end - self.window.segments[index + 1..]
                .iter()
                .map(|s| s.duration)
                .sum::<f64>()
        })
    }

    pub(crate) fn unseen_after(&self, name: &str) -> f64 {
        self.held_back
            + self
                .window
                .segments
                .iter()
                .rev()
                .take_while(|s| s.name != name)
                .map(|s| s.duration)
                .sum::<f64>()
    }

    pub(crate) fn contains_segment(&self, item: &Segment, original: Option<&str>) -> bool {
        self.window.get(&item.name).is_some_and(|clip| {
            clip.same_timing(item)
                || original
                    .is_some_and(|url| same_reload_clip(clip, &self.links[&item.name], item, url))
        })
    }

    pub(crate) fn refresh_links(
        &mut self,
        mirror: &View,
        originals: &mut HashMap<String, Vec<String>>,
    ) {
        for item in &self.window.segments {
            if mirror.contains_segment(item, Some(&self.links[&item.name]))
                && self.links[&item.name] != mirror.links[&item.name]
                && let Some(old) = self
                    .links
                    .insert(item.name.clone(), mirror.links[&item.name].clone())
            {
                remember_link(originals, &item.name, old);
            }
        }
    }
    // On the same rendition the upstream counter still identifies clips if
    // dates disappear. Another mirror must establish its own correspondence.
    pub fn reload(&mut self, prev: &View) -> bool {
        let (Some(base), Some(edge)) = (prev.upstream_base, self.edge().sequence) else {
            return self.stabilize(prev);
        };
        let mut upstream = prev.clone();
        for (i, clip) in upstream.window.segments.iter_mut().enumerate() {
            let Some(n) = base.checked_add(i as u64) else {
                return false;
            };
            clip.sequence = Some(n);
        }
        if !self.stabilize(&upstream) {
            return false;
        }
        let Some(local_edge) = prev.inferred_base.checked_add(edge - base) else {
            return false;
        };
        // Raw names can now belong to different local positions. Restore the
        // entire overlap and name the new tail together, as on the first switch.
        let clips = &self.window.segments;
        let placement = Placement {
            base: local_edge - (clips.len() - 1) as u64,
            overlap: clips.partition_point(|s| s.sequence <= upstream.edge().sequence),
            skip: 0,
        };
        self.stabilize_unnumbered(prev, placement);
        true
    }

    // Check progression and apply exactly the placement that was checked.
    // A stale numbered mirror can still supply an individual matching clip.
    pub fn stabilize(&mut self, prev: &View) -> bool {
        let reopening = !prev.window.live && self.window.live;
        if let (Some(a), Some(b)) = (prev.edge().sequence, self.edge().sequence) {
            if !self.stabilize_numbered(prev) || b < a || (b == a && reopening) {
                return false;
            }
            let first = prev.window.segments[0].sequence;
            let skip = self.window.segments.partition_point(|s| s.sequence < first);
            return self.trim_history(skip).is_some();
        }
        let Some(placement) = self.placement_after(prev) else {
            return false;
        };
        let overlap = placement.overlap;
        if !self.advance_clock(prev, placement.skip, overlap) {
            return false;
        }
        let incoming = &self.window.segments[placement.skip..];
        let mixed = prev.upstream_base.is_some()
            || prev.edge().sequence.is_some() != self.edge().sequence.is_some();
        // Judge continuity where the windows meet. A later encoder break
        // can reset the clock at the new edge.
        let connected = if overlap == 0 {
            adjacent(prev.edge(), &incoming[0])
        } else {
            !mixed || (prev.edge().clock.is_some() && incoming[overlap - 1].clock.is_some())
        };
        if (mixed || reopening) && !connected {
            return false;
        }
        let current = if reopening {
            overlap < incoming.len()
        } else if let Some((before, now)) = prev.edge().clock.zip(self.edge().clock)
            && prev.edge().discontinuity == self.edge().discontinuity
        {
            if Segment::same_clock(before, now) {
                overlap == incoming.len()
            } else {
                now > before
            }
        } else {
            // An overlap only in reverse indicates a stale page.
            connected || prev.overlap(self, 0) == 0
        };
        if !current || self.trim_history(placement.skip).is_none() {
            return false;
        }
        self.stabilize_unnumbered(prev, placement);
        true
    }

    // A later break can hide a rollback at an earlier clip. Check the whole
    // new tail, including clips that slide past while dates are missing.
    fn advance_clock(&mut self, prev: &View, skip: usize, overlap: usize) -> bool {
        let last = prev.edge();
        let mut period = last.discontinuity;
        let mut end = prev.edge_end();
        let (shared, tail) = self.window.segments[skip..].split_at(overlap);
        if let Some(clip) = shared.last()
            && let Some(start) = clip.clock
        {
            let observed = start + clip.duration;
            if end.is_some_and(|t| observed < t && !Segment::same_clock(observed, t)) {
                return false;
            }
            end = Some(observed);
        }
        for clip in tail {
            if clip.discontinuity < period {
                return false;
            }
            if clip.discontinuity > period {
                period = clip.discontinuity;
                end = None;
            }
            if let Some(start) = clip.clock
                && end.is_some_and(|t| start < t && !Segment::same_clock(start, t))
            {
                return false;
            }
            end = clip.clock.or(end).map(|t| t + clip.duration);
        }
        self.earliest_end = end;
        true
    }

    fn stabilize_numbered(&mut self, prev: &View) -> bool {
        let Some(first) = prev.window.segments[0].sequence else {
            return false;
        };
        let next = self
            .window
            .segments
            .partition_point(|s| s.sequence <= prev.edge().sequence);
        let mut current = self.advance_clock(prev, 0, next);
        // Signed URLs and the position of program-date tags can both change on a slide.
        for s in &mut self.window.segments[..next] {
            let Some(sequence) = s.sequence else {
                return false;
            };
            let Some(index) = sequence.checked_sub(first) else {
                continue;
            };
            // Keep matching names for isolated reads even on a stale page.
            let Some(old) = usize::try_from(index)
                .ok()
                .and_then(|i| prev.window.segments.get(i))
            else {
                return false;
            };
            if !s.compatible_timing(old) {
                current = false;
                continue;
            }
            // A date inferred from a nearby tag is absent from the local
            // name. If it disappears, check the path before reusing that name.
            let same = (old.name == s.name && old.clock.is_some() == s.clock.is_some())
                || same_reload_clip(s, &self.links[&s.name], old, &prev.links[&old.name]);
            if !same && (old.name == s.name || prev.upstream_base.is_some()) {
                current = false;
                continue;
            }
            // The sequence retains its observed time even if a changed
            // media path prevents reuse of the player's existing link.
            s.clock = s.clock.or(old.clock);
            if !same || old.name == s.name || prev.upstream_base.is_some() {
                continue;
            }
            self.body = self.body.replace(&s.name, &old.name);
            let url = self.links.remove(&s.name).unwrap();
            s.name = old.name.clone();
            self.links.insert(s.name.clone(), url);
        }
        current
    }

    fn observed(&self, clip: &Segment) -> Option<f64> {
        clip.clock
            .or_else(|| self.previous_dates.get(&clip.name).copied())
    }

    fn matches_clip(&self, clip: &Segment, prev: &View, old: &Segment) -> bool {
        let before = &prev.links[&old.name];
        let now = &self.links[&clip.name];
        let Some((a, b)) = self.observed(clip).zip(prev.observed(old)) else {
            return same_reload_clip(clip, now, old, before);
        };
        Segment::same_clock(a, b)
            && old.compatible_timing(clip)
            && (before == now
                || url::Url::parse(before)
                    .ok()
                    .zip(url::Url::parse(now).ok())
                    .is_some_and(|(a, b)| a.path() == b.path()))
    }

    // A trailing playlist can prove one clip without proving a new edge.
    // Keep the active numbering for the normal splice and player checks.
    pub fn rescue_clip(&self, prev: &View, name: &str) -> Option<View> {
        let old = prev.window.get(name)?;
        old.clock?;
        let mut matches = self
            .window
            .segments
            .iter()
            .filter(|clip| clip.clock.is_some() && self.matches_clip(clip, prev, old));
        let clip = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        let mut rescue = prev.clone();
        rescue
            .links
            .insert(name.to_owned(), self.links[&clip.name].clone());
        Some(rescue)
    }

    fn overlap(&self, prev: &View, skip: usize) -> usize {
        let old = &prev.window.segments;
        let clips = &self.window.segments[skip..];
        // Match the longest surviving suffix in order. An individual URL may
        // occur more than once, including at both ends of a sliding window.
        (1..=old.len().min(clips.len()))
            .rev()
            .find(|&n| {
                old[old.len() - n..]
                    .iter()
                    .zip(&clips[..n])
                    .all(|(a, b)| self.matches_clip(b, prev, a))
            })
            .unwrap_or(0)
    }

    // A narrower page can be completely inside the other, touching
    // neither end. Match the whole run, never just an isolated URL.
    fn offset_of(&self, other: &View) -> Option<usize> {
        let clips = &other.window.segments;
        self.window.segments.windows(clips.len()).position(|span| {
            span.iter()
                .zip(clips)
                .all(|(a, b)| self.matches_clip(a, other, b))
        })
    }

    // Check the whole range before accepting the first inferred number.
    fn placement_after(&self, prev: &View) -> Option<Placement> {
        let clips = &self.window.segments;
        let old = &prev.window.segments;
        // A wider refresh can prepend history before our first number.
        // Keep the old positions and only extend the live end.
        let mut skip = self.offset_of(prev).unwrap_or(0);
        let mut overlap = self.overlap(prev, skip);
        if overlap == 0 && prev.offset_of(self).is_some() {
            return None;
        }
        // A final recording can move to a different directory. Accept the
        // ending only if its entire dated tail matches the existing timeline.
        if overlap == 0
            && !self.window.live
            && clips.iter().rev().zip(old.iter().rev()).all(|(a, b)| {
                a.compatible_timing(b)
                    && a.clock
                        .zip(prev.observed(b))
                        .is_some_and(|(x, y)| Segment::same_clock(x, y))
            })
        {
            overlap = clips.len().min(old.len());
            skip = clips.len() - overlap;
        }
        if overlap == 0 {
            // A discontinuity counter orders periods even without dates.
            // A wider page can still share the tail of the current period.
            let period = prev.edge().discontinuity;
            skip = clips.partition_point(|clip| clip.discontinuity < period);
            if skip != 0 {
                overlap = self.overlap(prev, skip);
            }
            if overlap == 0
                && let Some(end) = prev.edge_end()
            {
                // A lower bound can exclude history within this period, but
                // only observed dates can prove the matching ending above.
                skip += clips[skip..]
                    .iter()
                    .take_while(|clip| {
                        clip.discontinuity == period
                            && clip
                                .clock
                                .is_some_and(|t| t < end && !Segment::same_clock(t, end))
                    })
                    .count();
            }
        }
        let len = clips.len() - skip;
        if len == 0 {
            return None;
        }
        let end = prev.edge_number().checked_add((len - overlap) as u64)?;
        Some(Placement {
            base: end - (len - 1) as u64,
            overlap,
            skip,
        })
    }

    // The first advertised sequence cannot move backwards. Use the same
    // cut as a handoff to carry the date and discontinuity count forward.
    fn trim_history(&mut self, skip: usize) -> Option<()> {
        if skip == 0 {
            return Some(());
        }
        let view = self.for_switch();
        let start = view.window.segments.get(skip)?;
        let cut = crate::handoff::Switch::new(None, &view.window, Some(start), true).ok()?;
        self.body = cut.project(&view.body, &view.window).ok()?;
        self.window.segments.drain(..skip);
        self.filter_links();
        Some(())
    }

    fn use_local_numbers(&mut self, base: u64) {
        self.inferred_base = base;
        self.upstream_base = self.window.segments[0].sequence;
        for clip in &mut self.window.segments {
            clip.sequence = None;
        }
        self.body = self
            .body
            .split_inclusive('\n')
            .filter(|line| !line.starts_with("#EXT-X-MEDIA-SEQUENCE:"))
            .collect();
    }

    fn stabilize_unnumbered(&mut self, prev: &View, placement: Placement) {
        let old = &prev.window.segments;
        let count = placement.overlap;
        let overlap = &old[old.len() - count..];
        self.previous_dates.clear();
        for (old, new) in overlap.iter().zip(&self.window.segments) {
            if new.clock.is_none()
                && let Some(date) = prev.observed(old)
            {
                self.previous_dates.insert(old.name.clone(), date);
            }
        }
        if placement.skip > 0 || self.edge().sequence.is_some() {
            self.use_local_numbers(placement.base);
        } else {
            self.inferred_base = placement.base;
        }
        let clips = &mut self.window.segments;
        if self.upstream_base.is_none()
            && count != 0
            && overlap
                .iter()
                .zip(clips.iter())
                .all(|(a, b)| a.name == b.name)
        {
            return;
        }
        // An accepted page with no overlap starts after the old edge, even
        // when it reuses the first URL of an earlier window.
        let mut previous = prev.edge().name.clone();
        let mut original = std::mem::take(&mut self.links);
        let mut positions = clips.iter_mut().enumerate();
        let mut body = String::with_capacity(self.body.len());
        for line in self.body.lines() {
            if line.starts_with('#') {
                body.push_str(line);
            } else {
                let (i, clip) = positions.next().unwrap();
                let url = original.remove(line).unwrap();
                previous = match overlap.get(i) {
                    Some(old) => old.name.clone(),
                    None => media::unnumbered_name(&previous, &url),
                };
                clip.name.clone_from(&previous);
                self.links.insert(previous.clone(), url);
                body.push_str(&previous);
            }
            body.push('\n');
        }
        self.body = body;
    }

    pub fn rewritten(&self, body: String) -> Result<Self> {
        let mut window = timeline::parse(&body)?.context("no replacement media")?;
        // The rewrite keeps a suffix, possibly shortening its first clip.
        // The body alone cannot recover dates retained from earlier reloads.
        for (clip, source) in window
            .segments
            .iter_mut()
            .rev()
            .zip(self.window.segments.iter().rev())
        {
            if clip.clock.is_none() && clip.name == source.name {
                clip.clock = source.clock.map(|t| t + (source.duration - clip.duration));
            }
        }
        let mut result = Self {
            body,
            window,
            inferred_base: self.inferred_base,
            upstream_base: None,
            earliest_end: self.earliest_end,
            previous_dates: self.previous_dates.clone(),
            links: self.links.clone(),
            held_back: 0.0,
        };
        result.filter_links();
        // A shortened cut must never alias a previously advertised full segment.
        let first = &mut result.window.segments[0];
        if let Some(original) = self.window.get(&first.name)
            && original.duration != first.duration
        {
            let key = format!("{}:{}", first.name, first.duration.to_bits());
            let name = format!("{:x}.ts", Sha256::digest(key.as_bytes()));
            let url = result
                .links
                .remove(&first.name)
                .context("missing cut media")?;
            result.links.insert(name.clone(), url);
            result.body = result.body.replace(&first.name, &name);
            first.name = name;
        }
        Ok(result)
    }
}

fn same_reload_clip(clip: &Segment, url: &str, old: &Segment, before: &str) -> bool {
    // A date tag can slide out. Only a stable sequence number lets us
    // ignore a changed signature without matching program dates.
    clip.compatible_timing(old)
        && (clip.clock.is_some() && old.clock.is_some()
            || url == before
            || clip.sequence.is_some() && url.split('?').next() == before.split('?').next())
}

pub(crate) fn adjacent(last: &Segment, next: &Segment) -> bool {
    match (last.sequence, next.sequence) {
        (Some(a), Some(b)) => a.checked_add(1) == Some(b),
        // Never bridge an undated gap just because local numbering advanced.
        _ => {
            last.discontinuity == next.discontinuity
                && last
                    .clock
                    .zip(next.clock)
                    .is_some_and(|(start, end)| Segment::same_clock(start + last.duration, end))
        }
    }
}

pub(crate) fn remember_link(links: &mut HashMap<String, Vec<String>>, name: &str, url: String) {
    let urls = links.entry(name.to_owned()).or_default();
    if !urls.contains(&url) {
        urls.push(url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handoff::Switch;

    fn view(raw: &str) -> View {
        let (body, links) =
            media::playlist(raw.as_bytes(), "https://hs.embedse.com/", "0").unwrap();
        let window = timeline::parse(&body).unwrap().unwrap();
        View {
            body,
            links,
            window,
            inferred_base: 0,
            upstream_base: None,
            earliest_end: None,
            previous_dates: HashMap::new(),
            held_back: 0.0,
        }
    }

    #[test]
    fn startup_retains_all_occurrences_before_the_reserve() {
        let v = view(
            "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:4,\na.ts\n#EXTINF:4,\nb.ts\n\
            #EXTINF:4,\nc.ts\n#EXTINF:4,\na.ts\n#EXTINF:4,\nd.ts\n",
        )
        .startup();
        assert_eq!(v.window.duration(), 16.0);
        assert_eq!(timeline::parse(&v.body).unwrap().unwrap(), v.window);
        assert_eq!(v.links.len(), 4);
        let clips = &v.window.segments;
        assert_ne!(clips[0].name, clips[3].name);
        assert_eq!(v.links[&clips[0].name], v.links[&clips[3].name]);
    }

    #[test]
    fn unnumbered_signed_links_keep_positions_across_a_partial_rotation() {
        let page = |start, token| {
            view(&format!(
                "#EXTM3U\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:{:02}Z\n\
             #EXTINF:4,\n{start}.ts\n#EXTINF:4,\n{}.ts?sig={token}\n#EXTINF:4,\n{}.ts?sig={token}\n",
                start * 4,
                start + 1,
                start + 2
            ))
        };
        let old = page(0, "a");
        let mut refreshed = page(0, "b");
        refreshed.stabilize(&old);
        assert_eq!(refreshed.player_body(), old.player_body());
        assert!(refreshed.links[&old.edge().name].ends_with("sig=b"));
        let mut slid = page(1, "c");
        slid.stabilize(&refreshed);
        assert_eq!(slid.inferred_base, 1);
        assert_eq!(slid.window.segments[..2], old.window.segments[1..]);
    }

    #[test]
    fn a_date_tag_can_enter_or_leave_an_unnumbered_window() {
        let page = |start, dated| {
            let mut raw = "#EXTM3U\n".to_owned();
            if dated {
                raw += &format!(
                    "#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:{:02}Z\n",
                    start * 4
                );
            }
            for n in start..start + 3 {
                raw += &format!("#EXTINF:4,\n{n}.ts\n");
            }
            view(&raw)
        };
        for dated in [true, false] {
            let old = page(0, dated);
            for start in [0, 1] {
                let mut next = page(start, !dated);
                assert!(next.stabilize(&old));
                assert_eq!(next.inferred_base, start as u64);
                assert_eq!(
                    next.window.segments[0].name,
                    old.window.segments[start].name
                );
                assert!(next.rescue_clip(&old, &old.edge().name).is_none());
            }
        }
    }

    #[test]
    fn dated_rescue_requires_one_matching_path_and_time() {
        let clip = "#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n#EXTINF:4,\na.ts\n";
        let old = view(&format!("#EXTM3U\n{clip}"));
        for incoming in [
            clip.repeat(2),
            clip.replace("a.ts", "b.ts"),
            clip.replace("00Z", "01Z"),
            clip.replace(":4,", ":3,"),
            format!("#EXT-X-DISCONTINUITY\n{clip}"),
        ] {
            let trailing = view(&format!("#EXTM3U\n{incoming}"));
            assert!(trailing.rescue_clip(&old, &old.edge().name).is_none());
        }
    }

    #[test]
    fn clockless_slides_do_not_reissue_earlier_periods() {
        let old =
            view("#EXTM3U\n#EXT-X-DISCONTINUITY-SEQUENCE:1\n#EXTINF:4,\nb.ts\n#EXTINF:4,\nc.ts\n");
        let earlier =
            "#EXTM3U\n#EXT-X-DISCONTINUITY-SEQUENCE:0\n#EXTINF:4,\nx.ts\n#EXTINF:4,\ny.ts\n";
        for end in ["", "#EXT-X-ENDLIST\n"] {
            assert!(!view(&format!("{earlier}{end}")).stabilize(&old));
        }
        for (counter, base) in [(1, 1), (2, 2)] {
            let mut next = view(&format!(
                "{earlier}{}#EXTINF:4,\nc.ts\n#EXTINF:4,\nd.ts\n",
                "#EXT-X-DISCONTINUITY\n".repeat(counter)
            ));
            assert!(next.stabilize(&old));
            assert_eq!(next.inferred_base, base);
            assert_eq!(next.window.segments.len(), 2);
            assert_eq!(
                next.window.segments[0].name == old.edge().name,
                counter == 1
            );
            assert_eq!(timeline::parse(&next.body).unwrap().unwrap(), next.window);
        }
    }

    #[test]
    fn an_older_or_retimed_recording_cannot_end_the_live_window() {
        let old = view(
            "#EXTM3U\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:04Z\n#EXTINF:4,\nb.ts\n#EXTINF:4,\nc.ts\n",
        );
        for (start, duration) in [(3, 4), (4, 3)] {
            let mut end = view(&format!(
                "#EXTM3U\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:0{start}Z\n#EXTINF:4,\nvod/b.ts\n#EXTINF:{duration},\nvod/c.ts\n#EXT-X-ENDLIST\n"
            ));
            assert!(!end.stabilize(&old));
        }
    }

    #[test]
    fn a_numbered_refresh_cannot_prepend_history_after_a_switch() {
        let page = |first, last| {
            let mut body =
                format!("#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:{first}\n");
            for n in first..=last {
                body += &format!("#EXTINF:4,\n{n}.ts\n");
            }
            view(&body)
        };
        let old = page(100, 102);
        let mut cut = Switch::new(None, &old.window, None, true).unwrap();
        let mut next = page(99, 103);
        assert!(next.stabilize(&old));
        let local = cut.rewrite(&next.body).unwrap();
        let window = timeline::parse(&local).unwrap().unwrap();
        assert_eq!(window, next.window);
        assert_eq!(window.segments[0].sequence, Some(100));
        assert_eq!(next.edge().sequence, Some(103));
        assert_eq!(next.links.len(), 4);
        let mut stale = page(99, 102);
        assert!(!stale.stabilize(&next));
    }

    #[test]
    fn renamed_recordings_after_an_undated_slide_keep_the_final_clip() {
        let old = view(
            "#EXTM3U\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n\
            #EXTINF:4,\na.ts\n#EXTINF:4,\nb.ts\n#EXTINF:4,\nc.ts\n",
        );
        let mut missing = view("#EXTM3U\n#EXTINF:4,\nb.ts\n#EXTINF:4,\nc.ts\n#EXTINF:4,\nd.ts\n");
        assert!(missing.reload(&old));
        for end in ["", "#EXT-X-ENDLIST\n"] {
            let mut next = view(&format!(
                "#EXTM3U\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:08Z\n\
                #EXTINF:4,\nnew/c.ts\n#EXTINF:4,\nnew/d.ts\n#EXTINF:4,\nnew/e.ts\n{end}"
            ));
            assert!(next.reload(&missing));
            assert_eq!(next.window.live, end.is_empty());
            assert_eq!(next.inferred_base, 4);
            assert_eq!(next.links.len(), 1);
            assert_eq!(next.edge().clock, Some(16.0));
        }
    }

    #[test]
    fn a_renamed_ending_can_match_dates_seen_before_a_tag_disappeared() {
        let clips = "#EXTINF:4,\na.ts\n#EXTINF:4,\nb.ts\n";
        let date = "#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n";
        let old = view(&format!("#EXTM3U\n{date}{clips}"));
        let mut missing = view(&format!("#EXTM3U\n{clips}"));
        assert!(missing.reload(&old));
        for duration in [3, 4] {
            let mut final_page = view(&format!(
                "#EXTM3U\n{date}#EXTINF:4,\nnew/a.ts\n\
                #EXTINF:{duration},\nnew/b.ts\n#EXT-X-ENDLIST\n"
            ));
            assert_eq!(final_page.reload(&missing), duration == 4);
            if duration == 4 {
                assert_eq!(final_page.edge().name, old.edge().name);
                assert!(final_page.player_body().contains("#EXT-X-ENDLIST"));
            }
        }
    }

    #[test]
    fn changed_paths_do_not_reissue_the_dated_prefix() {
        let old = view(
            "#EXTM3U\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n#EXTINF:4,\na.ts\n#EXTINF:4,\nb.ts\n",
        );
        let page = "#EXTM3U\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:04Z\n#EXTINF:4,\nelsewhere/b.ts\n#EXTINF:4,\nelsewhere/c.ts\n#EXT-X-ENDLIST\n";
        let mut next = view(page);
        next.stabilize(&old);
        assert_eq!(next.inferred_base, 2);
        assert_eq!(next.links.len(), 1);
        assert_eq!(next.edge().clock, Some(8.0));
        assert!(!next.window.live);
        assert_eq!(timeline::parse(&next.body).unwrap().unwrap(), next.window);
        let mut reload = view(page);
        reload.stabilize(&next);
        assert_eq!(reload.player_body(), next.player_body());
        let mut reset = view(
            "#EXTM3U\n#EXT-X-DISCONTINUITY\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n#EXTINF:4,\nd.ts\n",
        );
        // An unrelated clock reset cannot by itself reopen a finished
        // recording. The same reset is valid during live playback.
        assert!(!reset.stabilize(&next));
        assert!(reset.stabilize(&next.without_end().unwrap()));
        assert_eq!(reset.inferred_base, 3);
        assert_eq!(reset.edge().clock, Some(0.0));
        assert_eq!(reset.edge().discontinuity, 1);
    }

    #[test]
    fn a_returning_date_distinguishes_new_footage_on_an_unnumbered_loop() {
        let clips = "#EXTINF:4,\na.ts\n#EXTINF:4,\nb.ts\n";
        let dated = |second| {
            view(&format!(
                "#EXTM3U\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:{second:02}Z\n{clips}"
            ))
        };
        let old = dated(0);
        let mut prev = old.clone();
        for _ in 0..2 {
            let mut missing = view(&format!("#EXTM3U\n{clips}"));
            assert!(missing.reload(&prev));
            assert!(missing.rescue_clip(&old, &old.edge().name).is_none());
            prev = missing;
        }
        for start in [0, 8] {
            let mut next = dated(start);
            assert!(next.reload(&prev));
            assert_eq!(next.inferred_base, start / 4);
            assert!(
                next.links
                    .keys()
                    .all(|name| old.links.contains_key(name) == (start == 0))
            );
        }
    }

    #[test]
    fn unnumbered_loops_with_a_new_program_date_are_new_footage() {
        let dated = |second| {
            view(&format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\na.ts\n\
             #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:{second:02}Z\n#EXTINF:4,\na.ts\n"
            ))
        };
        let old = dated(4);
        let mut next = dated(12);
        next.stabilize(&old);
        assert!(next.links.keys().all(|name| !old.links.contains_key(name)));
        let mut reload = dated(12);
        reload.stabilize(&next);
        assert_eq!(next.body, reload.body);
        let published = reload.for_switch();
        assert_eq!(
            published.window,
            timeline::parse(&reload.player_body()).unwrap().unwrap()
        );
        assert_eq!(published.window.segments[0].sequence, Some(2));
        let backup = view("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:98\n#EXTINF:4,\nb.ts\n");
        let mut cut = Switch::new(Some(&published.window), &backup.window, None, false).unwrap();
        let page = cut.rewrite(&backup.body).unwrap();
        assert_eq!(
            timeline::parse(&page).unwrap().unwrap().segments[0].sequence,
            Some(4)
        );
    }

    #[test]
    fn clockless_refresh_preserves_a_pre_normalization_checkpoint() {
        let raw = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:42\n#EXTINF:4.000,\na.ts?sig=old\n";
        let mut old = view(raw);
        let name = old.edge().name.clone();
        let legacy = format!("{:x}.ts", Sha256::digest(b"0:42::#EXTINF:4.000,"));
        assert_ne!(legacy, name);
        old.body = old.body.replace(&name, &legacy);
        old.window.segments[0].name = legacy.clone();
        let url = old.links.remove(&name).unwrap();
        old.links.insert(legacy, url);
        let mut switch = Switch::new(None, &old.window, Some(old.edge()), true).unwrap();
        let mut changed = view(&raw.replace("a.ts", "other.ts"));
        changed.stabilize(&old);
        assert!(switch.rewrite(&changed.body).is_err());
        let mut next = view(&raw.replace("sig=old", "sig=new"));
        next.stabilize(&old);
        assert_eq!(next.window, old.window);
        assert!(next.links[&old.edge().name].ends_with("a.ts?sig=new"));
        assert!(switch.rewrite(&next.body).is_ok());
    }

    #[test]
    fn numbered_slides_cannot_replay_earlier_program_times() {
        let old = view(
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:10\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n\
            #EXTINF:4,\n10.ts\n#EXTINF:4,\n11.ts\n#EXTINF:4,\n12.ts\n",
        );
        for prefix in [
            "#EXT-X-MEDIA-SEQUENCE:13\n",
            "#EXT-X-MEDIA-SEQUENCE:12\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:08Z\n#EXTINF:4,\n12.ts\n",
        ] {
            for (time, reset, valid) in [
                ("08", "", false),
                ("10", "", false),
                ("11.999", "", true),
                ("12", "", true),
                ("16", "", true),
                ("00", "#EXT-X-DISCONTINUITY\n", true),
            ] {
                let mut next = view(&format!(
                    "#EXTM3U\n{prefix}{reset}#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:{time}Z\n#EXTINF:4,\n13.ts\n"
                ));
                assert_eq!(next.stabilize(&old), valid, "{prefix}{reset}{time}");
            }
        }
        // A valid first successor cannot excuse a later repeat.
        for numbered in ["", "#EXT-X-MEDIA-SEQUENCE:13\n"] {
            let mut next = view(&format!(
                "#EXTM3U\n{numbered}#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:12Z\n\
                 #EXTINF:4,\n13.ts\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:12Z\n#EXTINF:4,\n14.ts\n"
            ));
            assert!(!next.stabilize(&old));
        }
    }

    #[test]
    fn a_rebased_reload_cannot_overwrite_another_clips_link() {
        let page = |base: Option<u64>, paths: &str| {
            let mut body = "#EXTM3U\n".to_owned();
            if let Some(n) = base {
                body += &format!("#EXT-X-MEDIA-SEQUENCE:{n}\n");
            }
            body += "#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n";
            for path in paths.chars() {
                body += &format!("#EXTINF:4,\n{path}.ts\n");
            }
            view(&body)
        };
        let old = page(Some(100), "abc");
        let mut missing = page(None, "abc");
        assert!(missing.reload(&old));
        for base in [99, 98, 101, 100] {
            let mut restored = page(Some(base), "abc");
            assert!(restored.reload(&missing));
            for paths in ["abc", "abcd", "abcde"] {
                let mut next = page(Some(base), paths);
                assert!(next.reload(&restored));
                assert_eq!(next.links.len(), paths.len(), "base={base} paths={paths}");
                assert_eq!(timeline::parse(&next.body).unwrap().unwrap(), next.window);
                for (clip, path) in next.window.segments.iter().zip(paths.chars()) {
                    assert!(next.links[&clip.name].ends_with(&format!("/{path}.ts")));
                }
                assert_eq!(
                    &next.window.segments[..3],
                    missing.window.segments.as_slice()
                );
                restored = next;
            }
        }
    }

    #[test]
    fn a_return_to_unnumbered_media_still_needs_dates() {
        let page = |number, date| {
            view(&format!(
                "#EXTM3U\n{number}{date}#EXTINF:4,\na.ts\n#EXTINF:4,\nb.ts\n"
            ))
        };
        let date = "#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n";
        let old = page("", date);
        let mut numbered = page("#EXT-X-MEDIA-SEQUENCE:200\n", date);
        assert!(numbered.stabilize(&old));
        assert!(page("", date).stabilize(&numbered));
        assert!(!page("", "").stabilize(&numbered));
        assert!(!page("", "").reload(&numbered));
    }

    #[test]
    fn numbered_reloads_cannot_erase_a_known_clock() {
        let date = "#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n";
        let page = |date: &str| {
            view(&format!(
                "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:100\n{date}#EXTINF:4,\na.ts\n#EXTINF:4,\nb.ts\n#EXTINF:4,\nc.ts\n"
            ))
        };
        let mut undated = page("");
        assert!(undated.stabilize(&page(date)));
        for (start, paths, time, valid) in [
            (101, "bcd", "00", false),
            (101, "bcd", "04", true),
            (103, "def", "04", false),
            (103, "def", "12", true),
        ] {
            let mut body = format!(
                "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:{start}\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:{time}Z\n"
            );
            for path in paths.chars() {
                body += &format!("#EXTINF:4,\n{path}.ts\n");
            }
            let mut next = view(&body);
            assert_eq!(next.stabilize(&undated), valid, "{start} {time}");
        }
        for n in 103..=105 {
            let mut next = view(&format!(
                "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:{n}\n#EXTINF:4,\n{n}.ts\n"
            ));
            assert!(next.stabilize(&undated));
            undated = next;
        }
        for (period, time, valid) in [
            (0, "20", false),
            (0, "24", true),
            (0, "28", true),
            (1, "00", true),
        ] {
            let mut next = view(&format!(
                "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:106\n#EXT-X-DISCONTINUITY-SEQUENCE:{period}\n\
                 #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:{time}Z\n#EXTINF:4,\n106.ts\n"
            ));
            assert_eq!(next.stabilize(&undated), valid, "{period} {time}");
        }
    }

    #[test]
    fn a_changed_inferred_date_invalidates_a_numbered_overlap() {
        let old = view(
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:99\n\
            #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n#EXTINF:4,\n99.ts\n#EXTINF:4,\n100.ts\n",
        );
        let mut changed = view(
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4,\n100.ts\n\
            #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:09Z\n#EXTINF:4,\n101.ts\n",
        );
        assert_eq!(old.edge().name, changed.window.segments[0].name);
        assert_eq!(changed.window.segments[0].clock, Some(5.0));
        assert!(!changed.stabilize(&old));
    }

    #[test]
    fn a_numbered_cut_survives_a_date_tag_change_on_the_same_media_path() {
        let page = |first, dated, path, duration| {
            let prefix = if first { "#EXTINF:4,\n100.ts\n" } else { "" };
            let date = if dated {
                "#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:04Z\n"
            } else {
                ""
            };
            let suffix = if first { "" } else { "#EXTINF:4,\n102.ts\n" };
            let n = if first { 100 } else { 101 };
            view(&format!(
                "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:{n}\n{prefix}{date}#EXTINF:{duration},\n{path}.ts?sig={n}\n{suffix}"
            ))
        };
        for dated in [true, false] {
            let old = page(true, dated, "101", 4);
            let mut cut = Switch::new(None, &old.window, Some(old.edge()), true).unwrap();
            for (path, duration) in [("other", 4), ("101", 3), ("https://cdn.embedse.com/101", 4)] {
                let mut changed = page(false, !dated, path, duration);
                assert!(!changed.stabilize(&old) || cut.rewrite(&changed.body).is_err());
            }
            let mut next = page(false, !dated, "101", 4);
            assert!(next.stabilize(&old));
            assert!(cut.rewrite(&next.body).is_ok());
            assert!(next.links[&old.edge().name].ends_with("/101.ts?sig=101"));
            let mut trimmed = Switch::new(None, &old.window, Some(old.edge()), false).unwrap();
            trimmed.trim_start(1.0).unwrap();
            let local = next
                .rewritten(trimmed.rewrite(&next.body).unwrap())
                .unwrap();
            assert_eq!(local.window.segments[0].clock, Some(5.0));
        }
    }

    #[test]
    fn an_inferred_date_change_cannot_alias_a_different_media_path() {
        let old = view(
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:100\n\
            #EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n#EXTINF:4,\n100.ts\n#EXTINF:4,\n101.ts\n",
        );
        for path in ["101.ts?new", "other.ts", "https://cdn.embedse.com/101.ts"] {
            let mut next = view(&format!(
                "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:101\n#EXTINF:4,\n{path}\n"
            ));
            assert_eq!(old.edge().name, next.edge().name);
            let accepted = path == "101.ts?new";
            assert_eq!(next.reload(&old), accepted);
            assert_eq!(
                next.contains_segment(old.edge(), Some(&old.links[&old.edge().name])),
                accepted
            );
        }
    }

    #[test]
    fn a_host_change_cannot_erase_the_time_of_a_numbered_clip() {
        let header = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:100\n";
        let old = view(&format!(
            "{header}#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n#EXTINF:4,\na.ts\n"
        ));
        let media = "#EXTINF:4,\nhttps://cdn.embedse.com/a.ts\n";
        let mut missing = view(&format!("{header}{media}"));
        assert!(missing.reload(&old));
        assert_ne!(missing.edge().name, old.edge().name);
        for second in [0, 8] {
            let mut next = view(&format!(
                "{header}#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:0{second}Z\n{media}#EXT-X-ENDLIST\n"
            ));
            assert_eq!(next.reload(&missing), second == 0);
        }
    }

    #[test]
    fn rotating_signed_urls_keep_the_same_time_and_cut() {
        let page = |n, time, token| {
            view(&format!(
                "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:{n}\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:{time}Z\n\
            #EXTINF:4,\n{n}.ts?sig={token}\n#EXTINF:4,\n{}.ts?sig={token}\n",
                n + 1
            ))
        };
        let old = page(100, "00", "old");
        let mut switch = Switch::new(None, &old.window, Some(old.edge()), true).unwrap();
        let mut next = page(101, "04", "new");
        next.stabilize(&old);
        assert_eq!(next.window.segments[0], *old.edge());
        assert!(next.links[&old.edge().name].ends_with("101.ts?sig=new"));
        assert!(switch.rewrite(&next.body).is_ok());

        let mut shifted = page(101, "05", "other");
        shifted.stabilize(&next);
        assert!(switch.rewrite(&shifted.body).is_err());
    }
}
