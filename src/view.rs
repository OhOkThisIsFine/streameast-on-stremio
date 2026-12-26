//! One validated media rendition and its mapping between local and upstream names.
use crate::{
    buffer::Loader,
    media,
    timeline::{self, Segment, Window},
};
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::{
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
    pub held_back: f64,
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
            .filter(|line| line.trim() != "#EXT-X-ENDLIST")
            .collect();
        self.rewritten(body)
    }
    fn filter_links(&mut self) {
        self.links.retain(|k, _| self.window.get(k).is_some());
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
            let hidden = segments.pop().unwrap().duration;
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

    pub(crate) fn refresh_links(
        &mut self,
        mirror: &View,
        originals: &mut HashMap<String, Vec<String>>,
    ) {
        for item in &self.window.segments {
            if mirror.window.contains_segment(item)
                && self.links[&item.name] != mirror.links[&item.name]
                && let Some(old) = self
                    .links
                    .insert(item.name.clone(), mirror.links[&item.name].clone())
            {
                remember_link(originals, &item.name, old);
            }
        }
    }
    pub fn stabilize(&mut self, prev: &View) {
        // Signed URLs and the position of program-date tags can both change on a slide.
        for s in &mut self.window.segments {
            let Some(old) = prev
                .window
                .segments
                .iter()
                .find(|o| o.sequence.is_some() && o.sequence == s.sequence)
            else {
                continue;
            };
            if old.name == s.name || !s.same_timing(old) {
                continue;
            }
            // Older checkpoints hashed the original EXTINF spelling. Without
            // a date, require the same media path even if its signature rotated.
            if s.clock.is_none()
                && self.links[&s.name].split('?').next() != prev.links[&old.name].split('?').next()
            {
                continue;
            }
            self.body = self.body.replace(&s.name, &old.name);
            let url = self.links.remove(&s.name).unwrap();
            s.name = old.name.clone();
            self.links.insert(s.name.clone(), url);
        }
    }
    pub fn rewritten(&self, body: String) -> Result<Self> {
        let window = timeline::parse(&body)?.context("no replacement media")?;
        let mut result = Self {
            body,
            window,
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
        assert_eq!(v.links.len(), 3);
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
