//! Project a measured correspondence onto another HLS timeline.

use crate::{
    fingerprint,
    timeline::{Segment, Window},
};

// The checkpoint decoder maps names back to these static labels, never to
// string slices borrowed from the input packet.
type EvidenceKind = &'static str;

#[derive(Clone, Debug)]
#[cfg_attr(feature = "desktop", derive(serde::Serialize, serde::Deserialize))]
pub struct Evidence {
    pub primary: Segment,
    pub alternate: Segment,
    #[cfg_attr(feature = "desktop", serde(deserialize_with = "evidence_kind"))]
    pub kind: EvidenceKind,
    pub bitrate: u64,
    pub primary_rate: u64,
    pub codec: String,
    pub offset: f64,
}

#[cfg(feature = "desktop")]
fn evidence_kind<'de, D: serde::Deserializer<'de>>(de: D) -> Result<EvidenceKind, D::Error> {
    let kind = <&str as serde::Deserialize>::deserialize(de)?;
    [
        "unverified",
        "identical",
        "independent",
        "synchronized",
        "delayed",
        "incompatible",
    ]
    .into_iter()
    .find(|value| *value == kind)
    .ok_or_else(|| serde::de::Error::custom("unknown feed relationship"))
}

/// Keep the projection even when it falls outside the current sliding window.
pub(crate) enum Position {
    Clock(f64),
    Sequence(i128),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Match {
    Clip,
    // Only the start of the next clip is known.
    Successor,
    Cut,
}

// The matched anchor and the requested clip are checked separately. A
// sequence offset says nothing about the elapsed time *between* them.
fn between(window: &[Segment], anchor: u64, target: u64) -> Option<std::time::Duration> {
    let count = usize::try_from(anchor.abs_diff(target).saturating_sub(1)).ok()?;
    if count == 0 {
        return Some(std::time::Duration::ZERO);
    }
    let first = anchor.min(target) + 1;
    let start = window.iter().position(|s| s.sequence == Some(first))?;
    window
        .get(start..)?
        .get(..count)?
        .iter()
        .try_fold(std::time::Duration::ZERO, |sum, s| {
            sum.checked_add(std::time::Duration::try_from_secs_f64(s.duration).ok()?)
        })
}

impl Evidence {
    pub fn verified(&self) -> bool {
        matches!(self.kind, "identical" | "synchronized")
    }

    pub(crate) fn project(&self, segment: &Segment, mode: Match) -> Option<Position> {
        let emergency = mode == Match::Cut;
        let (a, b) = (&self.primary, &self.alternate);
        if !(self.verified() || emergency && self.kind == "delayed")
            || segment.discontinuity != a.discontinuity
        {
            return None;
        }
        match (a.clock, b.clock, segment.clock) {
            (Some(first), Some(second), Some(clock)) => {
                Some(Position::Clock(second + (clock - first) - self.offset))
            }
            (Some(_), Some(_), None) if !emergency => None,
            _ => {
                if a.duration != b.duration
                    || (mode != Match::Successor && segment.duration != a.duration)
                {
                    return None;
                }
                let shift = if emergency {
                    (self.offset / a.duration).round_ties_even() as i64
                } else {
                    0
                };
                let seq = i128::from(b.sequence?) + i128::from(segment.sequence?)
                    - i128::from(a.sequence?)
                    - i128::from(shift);
                Some(Position::Sequence(seq))
            }
        }
    }

    /// Unverified content cannot replace a segment. A delayed copy can guide
    /// the position of an explicit discontinuity if its overlap was measured.
    pub fn locate<'a>(
        &self,
        segment: &Segment,
        window: &'a Window,
        emergency: bool,
    ) -> Option<&'a Segment> {
        self.locate_in(
            &[],
            segment,
            window,
            if emergency { Match::Cut } else { Match::Clip },
        )
    }

    pub(crate) fn locate_in<'a>(
        &self,
        primary: &[Segment],
        segment: &Segment,
        window: &'a Window,
        mode: Match,
    ) -> Option<&'a Segment> {
        let candidate = match self.project(segment, mode)? {
            Position::Clock(when) => {
                let other = match mode {
                    Match::Clip => window.at(when + segment.duration / 2.0),
                    Match::Successor => window.at(when),
                    Match::Cut => window.at_cut(when),
                }?;
                // Program dates in the observed playlists have millisecond precision.
                if mode != Match::Cut && ((other.clock? - when) * 1000.0).round_ties_even() != 0.0 {
                    return None;
                }
                other
            }
            Position::Sequence(seq) => {
                let number = u64::try_from(seq).ok()?;
                if self.verified()
                    && between(primary, self.primary.sequence?, segment.sequence?)?
                        != between(&window.segments, self.alternate.sequence?, number)?
                {
                    return None;
                }
                window
                    .segments
                    .iter()
                    .find(|s| s.sequence == Some(number))?
            }
        };
        (candidate.discontinuity == self.alternate.discontinuity
            && (mode != Match::Clip || candidate.duration == segment.duration))
            .then_some(candidate)
    }
}

/// Prefer a wall-clock anchor. Otherwise compare distances from the upstream
/// live edges, including any startup cushion omitted from the local playlist.
pub fn sample_point<'a>(
    main: &Window,
    segment: &Segment,
    other: &'a Window,
    held_back: f64,
) -> Option<&'a Segment> {
    if let Some(point) = segment
        .clock
        .and_then(|t| other.at(t + segment.duration / 2.0))
    {
        return Some(point);
    }
    let index = main.segments.iter().position(|s| s == segment)?;
    let mut remaining = held_back
        + main.segments[index..]
            .iter()
            .map(|s| s.duration)
            .sum::<f64>()
        - segment.duration / 2.0;
    other.segments.iter().rev().find(|s| {
        if remaining < s.duration {
            return true;
        }
        remaining -= s.duration;
        false
    })
}

pub fn identify(a: &Segment, first: &[u8], b: &Segment, second: &[u8]) -> Evidence {
    let mut proof = Evidence {
        primary: a.clone(),
        alternate: b.clone(),
        kind: "unverified",
        bitrate: 0,
        primary_rate: 0,
        codec: String::new(),
        offset: 0.0,
    };
    // Both validated segments are already in memory. Direct equality avoids
    // allocating or hashing and works on hosts without the optional tools.
    if a.duration == b.duration && !first.is_empty() && first == second {
        proof.kind = "identical";
        proof.bitrate = (second.len() as f64 * 8.0 / b.duration).round_ties_even() as u64;
        return proof;
    }
    let Some(primary) = fingerprint::inspect(first) else {
        return proof;
    };
    let Some(alternate) = fingerprint::inspect(second) else {
        return proof;
    };
    let comparison = fingerprint::compare(&primary, &alternate);
    proof.kind = if !comparison.same_content {
        "independent"
    } else if comparison.compatible && a.duration == b.duration {
        "synchronized"
    } else if comparison.offset != 0.0 || primary.start != alternate.start {
        "delayed"
    } else {
        "incompatible"
    };
    proof.offset = comparison.offset;
    proof.bitrate = alternate.bitrate;
    proof.primary_rate = primary.bitrate;
    proof.codec = format!("{}/{}", alternate.video_codec, alternate.audio_codec);
    proof
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(seq: u64, clock: Option<f64>) -> Segment {
        Segment {
            name: format!("{seq}.ts"),
            duration: 4.0,
            clock,
            sequence: Some(seq),
            discontinuity: 0,
        }
    }
    fn window(segments: Vec<Segment>) -> Window {
        Window {
            segments,
            target: 4.0,
            live: true,
        }
    }

    #[test]
    fn direct_match_projects_sequence_but_never_wraps() {
        let (a, b) = (clip(23, None), clip(90, None));
        let proof = identify(&a, &[71; 188], &b, &[71; 188]);
        assert!(proof.verified());
        assert_eq!(proof.bitrate, 376);
        let next = clip(24, None);
        let peers = window(vec![next.clone(), clip(91, None)]);
        assert_eq!(proof.locate(&next, &peers, false), Some(&peers.segments[1]));
        assert!(proof.locate(&clip(u64::MAX, None), &peers, false).is_none());
        let changed = Segment {
            duration: 6.0,
            ..next
        };
        assert!(proof.locate(&changed, &peers, false).is_none());
        let empty = identify(&a, &[], &b, &[]);
        assert!(!empty.verified());
    }

    #[test]
    fn sequence_projection_requires_the_same_elapsed_time() {
        let main = window((23..=25).map(|n| clip(n, None)).collect());
        let mut other = window((90..=93).map(|n| clip(n, None)).collect());
        let proof = identify(&main.segments[0], b"same", &other.segments[0], b"same");
        let target = &main.segments[2];
        assert!(proof.locate(target, &other, false).is_none());
        assert_eq!(
            proof.locate_in(&main.segments, target, &other, Match::Clip),
            Some(&other.segments[2])
        );
        other.segments[1].duration = 2.0;
        other.segments[3].duration = 2.0;
        assert!(
            proof
                .locate_in(&main.segments, target, &other, Match::Clip)
                .is_none()
        );
        assert!(
            proof
                .locate_in(&main.segments, target, &other, Match::Cut)
                .is_none()
        );
        assert!(
            proof
                .locate_in(&main.segments, target, &other, Match::Successor)
                .is_none()
        );
    }

    #[test]
    fn emergency_cut_uses_the_start_when_segments_shorten() {
        let a = clip(23, Some(100.0));
        let b = clip(90, Some(100.0));
        let proof = identify(&a, b"same", &b, b"same");
        let next = clip(24, Some(104.0));
        let mut other = window(vec![clip(91, Some(104.0)), clip(92, Some(106.0))]);
        for s in &mut other.segments {
            s.duration = 2.0;
        }
        assert!(proof.locate(&next, &other, false).is_none());
        assert_eq!(proof.locate(&next, &other, true), Some(&other.segments[0]));
        assert_eq!(
            proof.locate_in(&[], &next, &other, Match::Successor),
            Some(&other.segments[0])
        );
        other.segments[0].clock = Some(103.999);
        assert!(
            proof
                .locate_in(&[], &next, &other, Match::Successor)
                .is_none()
        );
    }

    #[test]
    fn emergency_cut_does_not_replay_a_rounded_segment_boundary() {
        let duration = 3.992;
        let anchor = Segment {
            duration,
            ..clip(23, Some(100.001))
        };
        let proof = identify(&anchor, b"same", &anchor, b"same");
        // The primary restates its program date. The backup adds durations.
        let after = Segment {
            duration,
            ..clip(25, Some(103.993 + duration))
        };
        let previous = 100.001 + duration;
        let other = window(vec![
            Segment {
                duration,
                ..clip(24, Some(previous))
            },
            Segment {
                duration: 2.0,
                ..clip(25, Some(previous + duration))
            },
        ]);
        assert!(proof.locate(&after, &other, false).is_none());
        assert_eq!(proof.locate(&after, &other, true), Some(&other.segments[1]));
        // A one-millisecond difference is a boundary for an emergency cut,
        // not evidence of a precise match for seamless substitution.
        let a = clip(23, Some(100.0));
        let proof = identify(&a, b"same", &a, b"same");
        let next = clip(25, Some(108.0));
        let mut other = window(vec![a, clip(24, Some(104.001)), clip(25, Some(108.001))]);
        assert!(proof.locate(&next, &other, false).is_none());
        assert_eq!(proof.locate(&next, &other, true), Some(&other.segments[2]));
        other.segments.pop();
        assert!(proof.locate(&next, &other, true).is_none());
    }

    #[test]
    fn anchors_reject_drift_missing_dates_and_discontinuities() {
        let (a, b) = (clip(23, Some(100.0)), clip(90, Some(200.0)));
        let proof = identify(&a, &[71; 188], &b, &[71; 188]);
        let next = clip(24, Some(104.0));
        let other = clip(91, Some(204.0));
        let peers = window(vec![other.clone()]);
        assert_eq!(proof.locate(&next, &peers, false), Some(&other));
        for bad in [
            Segment {
                clock: Some(204.001),
                ..other.clone()
            },
            Segment {
                clock: None,
                ..other.clone()
            },
            Segment {
                duration: 6.0,
                ..other.clone()
            },
            Segment {
                discontinuity: 1,
                ..other.clone()
            },
        ] {
            assert!(proof.locate(&next, &window(vec![bad]), false).is_none());
        }
        for bad in [
            Segment {
                clock: None,
                ..next.clone()
            },
            Segment {
                discontinuity: 1,
                ..next.clone()
            },
        ] {
            assert!(proof.locate(&bad, &peers, false).is_none());
        }
    }

    #[test]
    fn clock_probe_and_startup_cushion() {
        let main = window(vec![clip(1, Some(100.0))]);
        let other = window(vec![clip(10, Some(100.0)), clip(11, Some(104.0))]);
        assert_eq!(
            sample_point(&main, &main.segments[0], &other, 0.0),
            Some(&other.segments[0])
        );
        let bare = window(vec![clip(10, None), clip(11, None)]);
        assert_eq!(
            sample_point(&main, &main.segments[0], &bare, 4.0),
            Some(&bare.segments[0])
        );
        assert!(sample_point(&main, &main.segments[0], &bare, 8.0).is_none());
    }

    #[test]
    fn only_measured_delays_can_position_an_emergency_cut() {
        let mut a = clip(23, Some(100.0));
        a.duration = 6.0;
        let b = clip(90, Some(200.0));
        let mut proof = identify(&a, b"bad", &b, b"other");
        assert_eq!(proof.kind, "unverified");
        let next = Segment {
            duration: 6.0,
            ..clip(24, Some(106.0))
        };
        let peers = window(vec![clip(91, Some(204.0)), clip(92, Some(208.0))]);
        proof.offset = 2.0;
        for kind in ["unverified", "incompatible", "independent", "delayed"] {
            proof.kind = kind;
            assert!(proof.locate(&next, &peers, false).is_none());
            assert_eq!(
                proof.locate(&next, &peers, true),
                (kind == "delayed").then_some(&peers.segments[0])
            );
        }
    }
}
