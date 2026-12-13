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
            let line = format!("{}\n", self.edge().name);
            if let Some(i) = self.body.find(&line) {
                self.body.truncate(i + line.len());
            }
            self.filter_links();
        }
        self
    }
    pub fn stabilize(&mut self, prev: &View) {
        // The same URL can gain a moving program-date tag, with observed 1ms rounding.
        for s in &mut self.window.segments {
            let Some(old) = prev
                .window
                .segments
                .iter()
                .find(|o| o.sequence.is_some() && o.sequence == s.sequence)
            else {
                continue;
            };
            if old.name == s.name
                || old.duration != s.duration
                || old.discontinuity != s.discontinuity
                || self.links[&s.name] != prev.links[&old.name]
            {
                continue;
            }
            if let (Some(a), Some(b)) = (s.clock, old.clock)
                && ((a * 1000.0).round() - (b * 1000.0).round()).abs() <= 1.0
            {
                self.body = self.body.replace(&s.name, &old.name);
                let url = self.links.remove(&s.name).unwrap();
                s.name = old.name.clone();
                self.links.insert(s.name.clone(), url);
            }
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
