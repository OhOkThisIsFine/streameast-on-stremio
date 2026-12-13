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

impl Evidence {
    pub fn verified(&self) -> bool {
        matches!(self.kind, "identical" | "synchronized")
    }

    pub(crate) fn project(&self, segment: &Segment, emergency: bool) -> Option<Position> {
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
                if a.duration != b.duration || segment.duration != a.duration {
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
        let candidate = match self.project(segment, emergency)? {
            Position::Clock(when) => {
                let other = window.at(when + segment.duration / 2.0)?;
                // Program dates in the observed playlists have millisecond precision.
                if !emergency && ((other.clock? - when) * 1000.0).round_ties_even() != 0.0 {
                    return None;
                }
                other
            }
            Position::Sequence(seq) => {
                let number = u64::try_from(seq).ok()?;
                window
                    .segments
                    .iter()
                    .find(|s| s.sequence == Some(number))?
            }
        };
        (candidate.discontinuity == self.alternate.discontinuity
            && (emergency || candidate.duration == segment.duration))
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
