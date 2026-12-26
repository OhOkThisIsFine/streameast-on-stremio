//! Preserve the local HLS timeline across successive reloads of a replacement broadcast.

use crate::timeline::{Segment, Window, parse};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, NaiveDateTime, TimeDelta};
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
#[cfg_attr(feature = "desktop", derive(serde::Serialize, serde::Deserialize))]
pub struct Switch {
    start: u64,
    trim: f64,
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
            trim: 0.0,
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

    pub(crate) fn source_sequence(&self, local: u64) -> Option<u64> {
        u64::try_from(i128::from(local) - self.offset).ok()
    }

    /// The first replacement clip has lost this much duplicated content.
    /// Keep the upstream window intact for validation on every reload.
    pub fn trim_start(&mut self, seconds: f64) -> Result<()> {
        ensure!(!self.seamless, "Cannot trim a seamless handoff");
        ensure!(self.trim == 0.0, "Replacement was already trimmed");
        let first = self
            .latest
            .segments
            .iter()
            .find(|s| s.sequence == Some(self.start))
            .context("Replacement start has expired")?;
        ensure!(
            seconds.is_finite() && seconds > 0.0 && seconds < first.duration,
            "Invalid replacement trim"
        );
        self.trim = seconds;
        Ok(())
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

        ensure!(
            shift < prior.len()
                || window.segments[0].discontinuity >= prior.last().unwrap().discontinuity,
            "Replacement discontinuity counter reset"
        );
        let out = self.project(body, &window)?;
        self.latest = window;
        Ok(out)
    }

    /// Apply the cut and local clock without accepting a playlist reload.
    /// An isolated read still has to match the exact advertised segment.
    pub(crate) fn project(&self, body: &str, window: &Window) -> Result<String> {
        let base = window.segments[0]
            .sequence
            .context("Missing replacement sequence")?;
        let skip = usize::try_from(self.start.saturating_sub(base))?;
        let first = window
            .segments
            .get(skip)
            .context("Replacement has not reached the cut")?;
        let incoming = first.sequence.context("Missing replacement sequence")?;
        let at_cut = incoming == self.start;
        let trim = if at_cut { self.trim } else { 0.0 };
        ensure!(trim < first.duration, "Replacement became too short");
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
            let stamp = DateTime::from_timestamp_micros(((clock + trim) * 1e6).round() as i64)
                .context("Invalid replacement date")?;
            writeln!(out, "#EXT-X-PROGRAM-DATE-TIME:{}", stamp.to_rfc3339())?;
        }
        for tag in tags {
            if trim > 0.0
                && let Some(info) = tag.strip_prefix("#EXTINF:")
            {
                let title = info.split_once(',').map_or("", |(_, title)| title);
                writeln!(out, "#EXTINF:{},{title}", first.duration - trim)?;
            } else if trim > 0.0
                && let Some(date) = tag.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:")
            {
                let delta = TimeDelta::from_std(std::time::Duration::try_from_secs_f64(trim)?)?;
                let stamp = if let Ok(time) = DateTime::parse_from_rfc3339(date) {
                    time.checked_add_signed(delta)
                        .context("Replacement date overflow")?
                        .to_rfc3339()
                } else {
                    // Keep an upstream date without a zone local, as in timeline::parse.
                    let time = date.parse::<NaiveDateTime>()?;
                    time.checked_add_signed(delta)
                        .context("Replacement date overflow")?
                        .format("%Y-%m-%dT%H:%M:%S%.f")
                        .to_string()
                };
                writeln!(out, "#EXT-X-PROGRAM-DATE-TIME:{stamp}")?;
            } else if tag.starts_with("#EXTINF:") || tag.starts_with("#EXT-X-PROGRAM-DATE-TIME:") {
                writeln!(out, "{tag}")?;
            }
        }
        for line in &lines[uris[skip]..] {
            if *line != "#EXT-X-ENDLIST" {
                writeln!(out, "{line}")?;
            }
        }
        if !window.live {
            writeln!(out, "#EXT-X-ENDLIST")?;
        }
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
    fn overlap_changes_only_the_first_visible_segment() {
        let old = window(&feed(98, 3, 6, 7));
        let dated = |start: u64| {
            feed(start, 4, 4, 2)
                .replacen(
                    "#EXTINF:",
                    &format!(
                        "#EXT-X-PROGRAM-DATE-TIME:1970-01-01T01:00:{:02}+01:00\n#EXTINF:",
                        (start - 20) * 4
                    ),
                    1,
                )
                .replace(
                    "#EXTINF:4,\nsegment-21.ts",
                    "#EXTINF:4,round,one\nsegment-21.ts",
                )
        };
        let body = dated(20);
        let source = window(&body);
        let mut switch =
            Switch::new(Some(&old), &source, Some(&source.segments[1]), false).unwrap();
        let raw = window(&switch.rewrite(&body).unwrap());
        switch.trim_start(1.25).unwrap();
        let cut = switch.rewrite(&body).unwrap();
        assert_eq!(switch.latest, source);
        assert_eq!(switch.rewrite(&body).unwrap(), cut);
        assert!(cut.contains("#EXTINF:2.75,round,one\nsegment-21.ts"));
        let mut expected = raw.clone();
        expected.segments[0].duration = 2.75;
        expected.segments[0].clock = Some(5.25);
        assert_eq!(window(&cut), expected);
        // The same start is now dated explicitly rather than through its predecessor.
        let next = window(&switch.rewrite(&dated(21)).unwrap());
        assert_eq!(&next.segments[..3], &expected.segments);
        let later = window(&switch.rewrite(&dated(22)).unwrap());
        assert_eq!(later.segments[..2], raw.segments[1..]);
        assert_eq!(later.segments[0].sequence, Some(102));
        assert_eq!(later.segments[0].discontinuity, 8);
    }

    #[test]
    fn trim_preserves_program_date_zone_across_midnight() {
        for zone in ["", "-08:00"] {
            let body = feed(10, 3, 4, 0).replacen(
                "#EXTINF:",
                &format!("#EXT-X-PROGRAM-DATE-TIME:2026-12-12T23:59:59.500{zone}\n#EXTINF:"),
                1,
            );
            let mut switch = Switch::new(None, &window(&body), None, false).unwrap();
            switch.trim_start(1.0).unwrap();
            let cut = switch.rewrite(&body).unwrap();
            assert!(cut.contains(&format!(
                "#EXT-X-PROGRAM-DATE-TIME:2026-12-13T00:00:00.500{zone}\n"
            )));
        }
    }

    #[test]
    fn trim_requires_a_single_partial_emergency_cut() {
        let body = feed(10, 3, 4, 0);
        let source = window(&body);
        let mut switch = Switch::new(None, &source, None, true).unwrap();
        assert!(switch.trim_start(1.0).is_err());
        let mut switch = Switch::new(None, &source, None, false).unwrap();
        for seconds in [f64::NAN, f64::INFINITY, -1.0, 0.0, 4.0, 5.0] {
            assert!(switch.trim_start(seconds).is_err());
        }
        switch.trim_start(1.0).unwrap();
        assert!(switch.trim_start(0.5).is_err());
        let cut = window(&switch.rewrite(&body).unwrap());
        assert_eq!(cut.segments[0].duration, 3.0);
        assert_eq!(cut.segments[0].clock, None);
        assert_eq!(cut.segments[1].duration, 4.0);
    }

    #[test]
    fn disjoint_window_cannot_undo_a_late_discontinuity() {
        let body = feed(20, 3, 4, 2).replace(
            "#EXTINF:4,\nsegment-21.ts",
            "#EXT-X-DISCONTINUITY\n#EXTINF:4,\nsegment-21.ts",
        );
        let mut switch = Switch::new(None, &window(&body), None, true).unwrap();
        assert!(switch.rewrite(&feed(23, 3, 4, 2)).is_err());
        assert!(switch.rewrite(&feed(23, 3, 4, 3)).is_ok());
    }

    #[test]
    fn end_marker_survives_before_or_after_the_cut() {
        let body = feed(20, 4, 4, 2);
        let mut switch = Switch::new(None, &window(&body), None, false).unwrap();
        for ended in [
            body.replacen("#EXTINF:", "#EXT-X-ENDLIST\n#EXTINF:", 1),
            format!("{body}#EXT-X-ENDLIST\n"),
        ] {
            let text = switch.rewrite(&ended).unwrap();
            assert!(!window(&text).live);
            assert_eq!(text.matches("#EXT-X-ENDLIST").count(), 1);
        }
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
