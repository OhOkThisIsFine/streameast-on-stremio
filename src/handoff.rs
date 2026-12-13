//! Preserve the local HLS timeline across successive reloads of a replacement broadcast.

use crate::timeline::{Segment, Window, parse};
use anyhow::{Context, Result, ensure};
use chrono::DateTime;
use std::fmt::Write;

fn initial(window: &Window) -> Option<&Segment> {
    // RFC 8216 §6.3.3 recommends starting at least three target durations from live.
    if window.live {
        let mut remaining = 0.0;
        for segment in window.segments.iter().rev() {
            remaining += segment.duration;
            if remaining >= 3.0 * window.target {
                return Some(segment);
            }
        }
    }
    window.segments.first()
}

#[derive(Clone, Debug)]
pub struct Switch {
    start: u64,
    pub(crate) seamless: bool,
    offset: i128,
    discontinuity: i128,
    target: f64,
    latest: Window,
}

impl Switch {
    pub fn new(
        previous: Option<&Window>,
        replacement: &Window,
        start: Option<&Segment>,
        seamless: bool,
    ) -> Result<Self> {
        let first = start
            .or_else(|| initial(replacement))
            .context("Empty replacement")?;
        ensure!(
            replacement.segments.contains(first),
            "Requested start outside replacement"
        );
        let start = first.sequence.context("Missing replacement sequence")?;
        let mut switch = Self {
            start,
            seamless,
            offset: 0,
            discontinuity: 0,
            target: replacement.target.ceil(),
            latest: replacement.clone(),
        };
        if let Some(previous) = previous {
            let last = previous.segments.last().context("Empty previous window")?;
            let next = last
                .sequence
                .map_or(previous.segments.len() as i128, |n| i128::from(n) + 1);
            switch.offset = next - i128::from(start);
            switch.discontinuity = i128::from(last.discontinuity) - i128::from(first.discontinuity);
            switch.target = switch.target.max(previous.target.ceil());
        }
        Ok(switch)
    }

    pub fn rewrite(&mut self, body: &str) -> Result<String> {
        let window = parse(body)?.context("Expected a media playlist")?;
        let prior = &self.latest.segments;
        let base = window.segments[0]
            .sequence
            .context("Missing replacement sequence")?;
        let old = prior[0].sequence.context("Missing prior sequence")?;
        ensure!(
            base >= old
                && window.segments.last().and_then(|s| s.sequence)
                    >= prior.last().and_then(|s| s.sequence),
            "Replacement window moved backwards"
        );
        let shift = usize::try_from(base - old).unwrap_or(usize::MAX);
        for (before, now) in prior.iter().skip(shift).zip(&window.segments) {
            ensure!(
                before.name == now.name && before.discontinuity == now.discontinuity,
                "Replacement reused a media sequence"
            );
        }

        let skip = usize::try_from(self.start.saturating_sub(base))?;
        let first = window
            .segments
            .get(skip)
            .context("Replacement has not reached the cut")?;
        let incoming = first.sequence.context("Missing replacement sequence")?;
        let at_cut = incoming == self.start;
        let sequence = u64::try_from(i128::from(incoming) + self.offset)?;
        sequence
            .checked_add((window.segments.len() - skip - 1) as u64)
            .context("Sequence overflow")?;
        // Once the marker slides out, its contribution moves into the counter.
        let counter = u64::try_from(
            i128::from(first.discontinuity)
                + self.discontinuity
                + i128::from(!at_cut && !self.seamless),
        )?;
        ensure!(
            first.discontinuity >= prior[0].discontinuity,
            "Replacement discontinuity counter reset"
        );

        let lines: Vec<_> = body.lines().collect();
        let uris: Vec<_> = lines
            .iter()
            .enumerate()
            .filter_map(|(i, line)| (!line.is_empty() && !line.starts_with('#')).then_some(i))
            .collect();
        let mut out = String::with_capacity(body.len());
        for line in &lines[..uris[0]] {
            if matches!(
                line.split(':').next(),
                Some(
                    "#EXTM3U"
                        | "#EXT-X-VERSION"
                        | "#EXT-X-INDEPENDENT-SEGMENTS"
                        | "#EXT-X-PLAYLIST-TYPE"
                )
            ) {
                writeln!(out, "{line}")?;
            }
        }
        writeln!(out, "#EXT-X-TARGETDURATION:{}", self.target)?;
        writeln!(out, "#EXT-X-MEDIA-SEQUENCE:{sequence}")?;
        writeln!(out, "#EXT-X-DISCONTINUITY-SEQUENCE:{counter}")?;
        if at_cut && !self.seamless {
            writeln!(out, "#EXT-X-DISCONTINUITY")?;
        }
        let begin = if skip == 0 { 0 } else { uris[skip - 1] + 1 };
        let tags = &lines[begin..uris[skip]];
        if let Some(clock) = first.clock
            && !tags
                .iter()
                .any(|tag| tag.starts_with("#EXT-X-PROGRAM-DATE-TIME:"))
        {
            let stamp = DateTime::from_timestamp_micros((clock * 1e6).round() as i64)
                .context("Invalid replacement date")?;
            writeln!(out, "#EXT-X-PROGRAM-DATE-TIME:{}", stamp.to_rfc3339())?;
        }
        for tag in tags {
            if tag.starts_with("#EXTINF:") || tag.starts_with("#EXT-X-PROGRAM-DATE-TIME:") {
                writeln!(out, "{tag}")?;
            }
        }
        for line in &lines[uris[skip]..] {
            writeln!(out, "{line}")?;
        }
        self.latest = window;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(seq: u64, count: u64, target: u64, counter: u64) -> String {
        let mut body = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{target}\n\
            #EXT-X-MEDIA-SEQUENCE:{seq}\n#EXT-X-DISCONTINUITY-SEQUENCE:{counter}\n"
        );
        for n in seq..seq + count {
            writeln!(body, "#EXTINF:4,\nsegment-{n}.ts").unwrap();
        }
        body
    }

    fn window(body: &str) -> Window {
        parse(body).unwrap().unwrap()
    }

    #[test]
    fn cut_advances_once_across_reloads() {
        let old = window(&feed(98, 3, 6, 7));
        let body = feed(20, 6, 4, 2);
        for seamless in [false, true] {
            let mut switch = Switch::new(Some(&old), &window(&body), None, seamless).unwrap();
            let first = switch.rewrite(&body).unwrap();
            assert_eq!(switch.rewrite(&body).unwrap(), first);
            assert_eq!(first.contains("#EXT-X-DISCONTINUITY\n"), !seamless);
            let w = window(&first);
            assert_eq!(w.target, 6.0);
            assert_eq!(w.segments.len(), 3);
            assert_eq!(w.segments[0].name, "segment-23.ts");
            assert_eq!(w.segments[0].sequence, Some(101));
            assert_eq!(w.segments[0].discontinuity, 7 + u64::from(!seamless));
            let middle = window(&switch.rewrite(&feed(21, 6, 4, 2)).unwrap());
            assert_eq!(middle.segments[..3], w.segments);
            let later = feed(24, 6, 4, 2).replace(
                "#EXTINF:4,\nsegment-27.ts",
                "#EXT-X-DISCONTINUITY\n#EXTINF:4,\nsegment-27.ts",
            );
            let later = window(&switch.rewrite(&later).unwrap());
            assert_eq!(later.segments[0], w.segments[1]);
            assert_eq!(later.segments[3].discontinuity, 8 + u64::from(!seamless));
            let newest = switch.rewrite(&feed(28, 6, 4, 3)).unwrap();
            assert!(!newest.contains("#EXT-X-DISCONTINUITY\n"));
            assert_eq!(window(&newest).segments[0].sequence, Some(106));
        }
    }

    #[test]
    fn trim_reconstructs_clock_and_collapses_initial_break() {
        let body = feed(170, 4, 4, 0).replacen(
            "#EXTINF:",
            "#EXT-X-DISCONTINUITY\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n#EXTINF:",
            1,
        );
        let replacement = window(&body);
        let previous = window(&feed(0, 2, 4, 0).replace("#EXT-X-MEDIA-SEQUENCE:0\n", ""));
        let mut switch = Switch::new(
            Some(&previous),
            &replacement,
            Some(&replacement.segments[1]),
            false,
        )
        .unwrap();
        let cut = switch.rewrite(&body).unwrap();
        assert!(!cut.contains("segment-170.ts"));
        assert!(cut.contains("#EXT-X-DISCONTINUITY\n#EXT-X-PROGRAM-DATE-TIME:"));
        let w = window(&cut);
        assert_eq!(w.segments[0].clock, Some(4.0));
        assert_eq!(w.segments[0].sequence, Some(2));
    }

    #[test]
    fn invalid_reload_does_not_mutate_switch() {
        let body = feed(30, 4, 4, 0);
        let replacement = window(&body);
        let missing = body.replace("#EXT-X-MEDIA-SEQUENCE:30\n", "");
        assert!(Switch::new(None, &window(&missing), None, false).is_err());
        let mut switch = Switch::new(None, &replacement, None, false).unwrap();
        let first = switch.rewrite(&body).unwrap();
        for stale in [
            missing,
            feed(0, 4, 4, 0),
            feed(30, 3, 4, 0),
            body.replace("segment-32.ts", "alien.ts"),
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000\nmain.m3u8\n".to_owned(),
        ] {
            assert!(switch.rewrite(&stale).is_err());
        }
        assert_eq!(switch.rewrite(&body).unwrap(), first);
    }
}
