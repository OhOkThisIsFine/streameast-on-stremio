//! Timing for a validated, locally rewritten HLS playlist.

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, NaiveDateTime};

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "desktop", derive(serde::Serialize, serde::Deserialize))]
pub struct Segment {
    pub name: String,
    pub duration: f64,
    pub clock: Option<f64>,
    pub sequence: Option<u64>,
    pub discontinuity: u64,
}

impl Segment {
    // The position of date tags can change with observed 1ms rounding.
    pub(crate) fn same_clock(a: f64, b: f64) -> bool {
        ((a * 1000.0).round() - (b * 1000.0).round()).abs() <= 1.0
    }

    pub(crate) fn can_follow(&self, last: &Self) -> bool {
        if self.discontinuity != last.discontinuity {
            return self.discontinuity > last.discontinuity;
        }
        let (Some(start), Some(previous)) = (self.clock, last.clock) else {
            return true;
        };
        let expected = previous + last.duration;
        Self::same_clock(start, expected)
            // A sliding window can have already lost the exact successor.
            || (start > expected && self.sequence.zip(last.sequence).is_some_and(|(n, prev)| n.saturating_sub(prev) > 1))
    }

    // A reload can omit a date. It cannot contradict an observed clock.
    pub(crate) fn compatible_timing(&self, other: &Self) -> bool {
        (self.sequence == other.sequence
            || (self.clock.is_some()
                && other.clock.is_some()
                && (self.sequence.is_none() || other.sequence.is_none())))
            && self.duration == other.duration
            && self.discontinuity == other.discontinuity
            && self
                .clock
                .zip(other.clock)
                .is_none_or(|(a, b)| Self::same_clock(a, b))
    }

    pub(crate) fn same_timing(&self, other: &Self) -> bool {
        self.clock.is_some() == other.clock.is_some() && self.compatible_timing(other)
    }

    // A rounded end at the cut is already played, even when the next
    // segment has not arrived yet.
    pub(crate) fn ends_after(&self, clock: f64) -> bool {
        self.clock.is_some_and(|start| {
            let end = start + self.duration;
            end > clock && !Self::same_clock(end, clock)
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "desktop", derive(serde::Serialize, serde::Deserialize))]
pub struct Window {
    pub segments: Vec<Segment>,
    pub target: f64,
    pub live: bool,
}

impl Window {
    pub fn duration(&self) -> f64 {
        self.segments.iter().map(|s| s.duration).sum()
    }

    pub fn get(&self, name: &str) -> Option<&Segment> {
        self.segments.iter().find(|s| s.name == name)
    }

    pub fn following(&self, name: &str) -> Option<&Segment> {
        let mut segments = self.segments.iter();
        segments.find(|s| s.name == name)?;
        segments.next()
    }

    pub fn at(&self, clock: f64) -> Option<&Segment> {
        self.unique(|s| {
            s.clock.is_some_and(|start| {
                ((start - clock) * 1000.0).round() <= 0.0
                    && ((start + s.duration - clock) * 1000.0).round() > 0.0
            })
        })
    }

    pub(crate) fn at_cut(&self, clock: f64) -> Option<&Segment> {
        self.unique(|s| {
            s.clock
                .is_some_and(|start| start <= clock || Segment::same_clock(start, clock))
                && s.ends_after(clock)
        })
    }

    /// Reject ambiguous matches if a clock repeats after an encoder reset.
    fn unique(&self, matches: impl Fn(&Segment) -> bool) -> Option<&Segment> {
        let mut matches = self.segments.iter().filter(|s| matches(s));
        let candidate = matches.next()?;
        matches.next().is_none().then_some(candidate)
    }
}

fn seconds(arg: &str) -> Result<f64> {
    let n = arg.parse::<f64>()?;
    ensure!(
        n > 0.0 && n.is_finite() && std::time::Duration::try_from_secs_f64(n).is_ok(),
        "Invalid playlist duration"
    );
    Ok(n)
}

fn program_date(arg: &str) -> Result<Option<f64>> {
    if let Ok(stamp) = DateTime::parse_from_rfc3339(arg) {
        return Ok(Some(
            stamp.timestamp() as f64 + f64::from(stamp.timestamp_subsec_nanos()) / 1e9,
        ));
    }
    // A date without a UTC offset cannot safely be compared to another source.
    arg.parse::<NaiveDateTime>()
        .context("Invalid program date")?;
    Ok(None)
}

/// A master playlist has no media timeline.
pub fn parse(body: &str) -> Result<Option<Window>> {
    let mut segments: Vec<Segment> = Vec::new();
    let mut target = None;
    let mut duration = None;
    let mut clock = None;
    let mut base: Option<u64> = None;
    let mut discontinuity = 0_u64;
    let mut live = true;
    for line in body.lines() {
        let (tag, arg) = line.split_once(':').unwrap_or((line, ""));
        match tag {
            "#EXT-X-STREAM-INF" => return Ok(None),
            "#EXT-X-TARGETDURATION" => target = Some(seconds(arg)?),
            "#EXT-X-MEDIA-SEQUENCE" | "#EXT-X-DISCONTINUITY-SEQUENCE" => {
                ensure!(
                    segments.is_empty() && arg.bytes().all(|b| b.is_ascii_digit()),
                    "Invalid playlist sequence"
                );
                if tag == "#EXT-X-MEDIA-SEQUENCE" {
                    base = Some(arg.parse()?);
                } else {
                    discontinuity = arg.parse()?;
                }
            }
            "#EXT-X-DISCONTINUITY" => {
                discontinuity = discontinuity
                    .checked_add(1)
                    .context("Discontinuity overflow")?;
                clock = None;
            }
            "#EXT-X-PROGRAM-DATE-TIME" => clock = program_date(arg)?,
            "#EXT-X-ENDLIST" => live = false,
            "#EXTINF" => {
                ensure!(duration.is_none(), "Missing segment URI");
                duration = Some(seconds(arg.split(',').next().unwrap_or_default())?);
            }
            _ if !line.is_empty() && !line.starts_with('#') => {
                ensure!(
                    line.ends_with(".ts") && !line.contains(['/', '\\']),
                    "Expected local media"
                );
                let length = duration.take().context("Missing segment duration")?;
                let sequence = base
                    .map(|n| {
                        n.checked_add(segments.len() as u64)
                            .context("Sequence overflow")
                    })
                    .transpose()?;
                segments.push(Segment {
                    name: line.to_owned(),
                    duration: length,
                    clock,
                    sequence,
                    discontinuity,
                });
                if let Some(time) = &mut clock {
                    *time += length;
                }
            }
            _ => {}
        }
    }
    ensure!(
        !segments.is_empty() && duration.is_none(),
        "Incomplete media playlist"
    );

    // A date tag can first appear partway through a continuity period.
    for i in (1..segments.len()).rev() {
        let current = &segments[i];
        let previous = &segments[i - 1];
        if previous.clock.is_none() && previous.discontinuity == current.discontinuity {
            segments[i - 1].clock = current.clock.map(|t| t - previous.duration);
        }
    }
    let target = target.unwrap_or_else(|| segments.iter().map(|s| s.duration).fold(0.0, f64::max));
    Ok(Some(Window {
        segments,
        target,
        live,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_clock_in_both_directions() {
        let body = "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:31\n\
            #EXTINF:4.5,\na.ts\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T01:00:08.500+01:00\n\
            #EXTINF:3,\nb.ts\n#EXTINF:2.5,\nc.ts\n";
        let w = parse(body).unwrap().unwrap();
        assert!(w.live);
        assert_eq!(w.target, 5.0);
        assert_eq!(w.duration(), 10.0);
        assert_eq!(w.at(4.0), w.get("a.ts"));
        assert_eq!(w.at(8.5), w.following("a.ts"));
        assert_eq!(w.at(13.0).unwrap().sequence, Some(33));
        assert_eq!(w.at(14.0), None);
    }

    #[test]
    fn discontinuities_and_dates_without_zone_are_not_anchors() {
        let body = "#EXTM3U\n#EXT-X-DISCONTINUITY-SEQUENCE:3\n\
            #EXT-X-PROGRAM-DATE-TIME:2026-12-12T10:00:00\n#EXTINF:4.5,\na.ts\n\
            #EXT-X-DISCONTINUITY\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:08Z\n#EXTINF:3,\nb.ts\n\
            #EXT-X-DISCONTINUITY\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:08Z\n#EXTINF:3,\nc.ts\n\
            #EXT-X-DISCONTINUITY\n#EXTINF:2,\nd.ts\n#EXT-X-ENDLIST\n";
        let w = parse(body).unwrap().unwrap();
        assert!(!w.live);
        assert_eq!(w.target, 4.5);
        assert_eq!(w.segments[0].clock, None);
        assert_eq!(w.segments[1].clock, Some(8.0));
        assert_eq!(w.segments[3].clock, None);
        assert_eq!(w.segments[3].discontinuity, 6);
        assert_eq!(w.at(9.0), None);
    }

    #[test]
    fn rejects_invalid_media_and_recognizes_master() {
        assert_eq!(
            parse("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nmain.m3u8\n").unwrap(),
            None
        );
        for bad in [
            "",
            "a.ts",
            "#EXTINF:1,",
            "#EXTINF:inf,\na.ts",
            "#EXTINF:0,\na.ts",
            "#EXT-X-TARGETDURATION:NaN\n#EXTINF:2,\na.ts",
            "#EXT-X-MEDIA-SEQUENCE:-1\n#EXTINF:2,\na.ts",
            "#EXT-X-MEDIA-SEQUENCE:18446744073709551615\n#EXTINF:2,\na.ts\n#EXTINF:2,\nb.ts",
            "#EXT-X-PROGRAM-DATE-TIME:oops\n#EXTINF:2,\na.ts",
            "#EXTINF:1,\nhttps://example.org/a.ts",
        ] {
            assert!(parse(&format!("#EXTM3U\n{bad}")).is_err(), "{bad}");
        }
    }
}
