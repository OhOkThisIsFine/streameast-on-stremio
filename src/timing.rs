//! Shift MPEG-TS program, decode and presentation clocks together, without transcoding.

pub const HZ: i64 = 90_000;
pub const MASK: i64 = (1 << 33) - 1;
pub const PACKET: usize = 188;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Program,
    Video,
    Other,
}

/// Visit ordinary unscrambled MPEG-2 PES clock fields. Only header starts carry timestamps.
fn fields(packet: &[u8], mut visit: impl FnMut(Kind, usize)) -> Option<()> {
    if packet.len() != PACKET || packet[0] != 0x47 || packet[3] & 0xc0 != 0 {
        return None;
    }
    let mut pos = 4;
    if packet[3] & 0x20 != 0 {
        pos += usize::from(packet[4]) + 1;
        if pos > PACKET {
            return None;
        }
        if packet[4] != 0 {
            let mut i = 6;
            for mask in [0x10, 0x08] {
                if packet[5] & mask != 0 {
                    if i + 6 > pos {
                        return None;
                    }
                    visit(Kind::Program, i);
                    i += 6;
                }
            }
        }
    }
    if packet[3] & 0x10 == 0 || packet[1] & 0x40 == 0 {
        return Some(());
    }
    let pes = &packet[pos..];
    // A PES prefix split before the stream id could hide an audio or video
    // clock in the continuation packet. Never shift only the other tracks.
    if pes.len() < 4 && [0, 0, 1].starts_with(pes) {
        return None;
    }
    if !pes.starts_with(&[0, 0, 1]) || !matches!(pes[3], 0xc0..=0xef | 0xbd) {
        return Some(());
    }
    if pes.len() < 9 || pes[6] & 0xc0 != 0x80 {
        return None;
    }
    let flags = pes[7] >> 6;
    if flags & 2 != 0 {
        let size = if flags == 3 { 10 } else { 5 };
        if usize::from(pes[8]) < size || pes.len() < 9 + size {
            return None; // Split or truncated PES clock.
        }
        visit(
            if pes[3] >= 0xe0 {
                Kind::Video
            } else {
                Kind::Other
            },
            pos + 9,
        );
        if flags == 3 {
            visit(Kind::Other, pos + 14);
        }
    }
    Some(())
}

fn read_stamp(b: &[u8]) -> Option<i64> {
    if b[0] & b[2] & b[4] & 1 == 0 {
        return None;
    }
    Some(
        (i64::from((b[0] >> 1) & 7) << 30)
            | (i64::from(b[1]) << 22)
            | (i64::from(b[2] >> 1) << 15)
            | (i64::from(b[3]) << 7)
            | i64::from(b[4] >> 1),
    )
}

pub fn first_video(data: &[u8]) -> Option<i64> {
    for packet in data.chunks(PACKET) {
        let mut video = None;
        fields(packet, |kind, i| {
            if kind == Kind::Video {
                video = Some(i);
            }
        })?;
        if let Some(i) = video {
            return read_stamp(&packet[i..]);
        }
    }
    None
}

fn shifted(kind: Kind, b: &[u8], delta: i64) -> Option<[u8; 5]> {
    if kind == Kind::Program {
        // The 33-bit base occupies the top bits. Preserve reserved bits and the PCR extension.
        let raw = b[..5]
            .iter()
            .fold(0_i64, |n, &byte| (n << 8) | i64::from(byte));
        let value = ((((raw >> 7) + delta) & MASK) << 7) | (raw & 0x7f);
        return value.to_be_bytes()[3..].try_into().ok();
    }
    let t = (read_stamp(b)? + delta) & MASK;
    Some([
        (b[0] & 0xf0) | ((t >> 29) as u8 & 0x0e) | 1,
        (t >> 22) as u8,
        (t >> 14) as u8 & 0xfe | 1,
        (t >> 7) as u8,
        (t << 1) as u8 | 1,
    ])
}

fn patches(data: &[u8], offset: i64, mut emit: impl FnMut(usize, [u8; 5])) -> bool {
    let delta = offset & MASK;
    if delta == 0 {
        return true;
    }
    for (index, packet) in data.chunks(PACKET).enumerate() {
        let mut valid = true;
        let result = fields(packet, |kind, i| {
            if let Some(bytes) = shifted(kind, &packet[i..], delta) {
                emit(index * PACKET + i, bytes);
            } else {
                valid = false;
            }
        });
        if result.is_none() || !valid {
            return false;
        }
    }
    true
}

/// A matching first timestamp only guarantees continuity if the entire clip
/// can receive the same adjustment when the player fetches it.
pub(crate) fn continues(data: &[u8], offset: i64, expected: i64) -> bool {
    first_video(data).is_some_and(|v| (v + offset) & MASK == expected)
        && patches(data, offset, |_, _| {})
}

/// Return false and leave the input intact if any packet has unsupported fields.
pub fn translate(data: &mut [u8], offset: i64) -> bool {
    // Stage just the five-byte patches so malformed late packets cannot cause a partial shift.
    let mut edits = Vec::new();
    if !patches(data, offset, |i, bytes| edits.push((i, bytes))) {
        return false;
    }
    for (i, bytes) in edits {
        data[i..i + 5].copy_from_slice(&bytes);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(prefix: u64, t: i64) -> [u8; 5] {
        let t = (t & MASK) as u64;
        let value = (prefix << 36)
            | ((t >> 30) << 33)
            | (1 << 32)
            | (((t >> 15) & 0x7fff) << 17)
            | (1 << 16)
            | ((t & 0x7fff) << 1)
            | 1;
        value.to_be_bytes()[3..].try_into().unwrap()
    }

    fn packet_pair(t: i64) -> Vec<u8> {
        let mut bytes = vec![0x47, 0x41, 1, 0x11, 0, 0, 1, 0xc0, 0, 0xb2, 0x80, 0x80, 5];
        bytes.extend(stamp(2, t - 1920));
        bytes.resize(PACKET, b'a');
        bytes.extend([0x47, 0x41, 0, 0x32, 13, 0x18]);
        for (base, ext) in [(t - 9000, 299), (t - 12000, 1)] {
            let pcr = ((base & MASK) << 15) | (0x3f << 9) | ext;
            bytes.extend_from_slice(&pcr.to_be_bytes()[2..]);
        }
        bytes.extend([0, 0, 1, 0xe0, 0, 0, 0x80, 0xc0, 10]);
        bytes.extend(stamp(3, t));
        bytes.extend(stamp(1, t - 3003));
        bytes.resize(2 * PACKET, b'v');
        bytes
    }

    #[test]
    fn every_clock_moves_together_across_wraps() {
        for start in [0, MASK, 0x123456789] {
            for delta in [0, 1, -1, HZ, -HZ, MASK + 2, -MASK - 2] {
                let mut data = packet_pair(start);
                assert_eq!(first_video(&data), Some(start));
                assert!(translate(&mut data, delta));
                assert_eq!(data, packet_pair(start + delta));
                assert_eq!(first_video(&data), Some((start + delta) & MASK));
                assert!(translate(&mut data, -delta));
                assert_eq!(data, packet_pair(start));
            }
        }
    }

    #[test]
    fn continuation_and_audio_do_not_anchor_video() {
        let mut pair = packet_pair(12345);
        assert_eq!(first_video(&pair[..PACKET]), None);
        pair[PACKET + 1] &= !0x40;
        let video = &mut pair[PACKET..];
        let before = video.to_vec();
        assert_eq!(first_video(video), None);
        assert!(translate(video, HZ));
        // PCR and OPCR belong to the adaptation field on any packet. Only
        // payload resembling a PES header must be left untouched here.
        let payload = 5 + usize::from(before[4]);
        let mut expected = packet_pair(12345 + HZ);
        expected[PACKET + 1] &= !0x40;
        assert_eq!(&video[..payload], &expected[PACKET..PACKET + payload]);
        assert_eq!(&video[payload..], &before[payload..]);
    }

    #[test]
    fn split_audio_header_prevents_a_seamless_shift() {
        let start = 4 * HZ;
        let offset = 10 * HZ;
        let data = packet_pair(start);
        assert!(continues(&data, offset, start + offset));
        for size in [1, 2, 3, 13] {
            let mut split = data.clone();
            split.extend([0x47, 0x41, 1, 0x32, (PACKET - 5 - size) as u8, 0]);
            split.resize(3 * PACKET - size, 0xff);
            split.extend(&data[4..4 + size]);
            split.extend([0x47, 0x01, 1, 0x13]);
            split.extend(&data[4 + size..PACKET]);
            split.resize(4 * PACKET, 0xff);
            assert_eq!(first_video(&split), Some(start));
            assert!(!continues(&split, offset, start + offset));
            let before = split.clone();
            assert!(!translate(&mut split, offset));
            assert_eq!(split, before);
        }
    }

    #[test]
    fn malformed_later_packet_aborts_all_edits() {
        for (position, value) in [
            (0, b'X'),
            (3, 0xb2),
            (4, 255),
            (4, 6),
            (26, 5),
            (27, 0),
            (PACKET, 0),
        ] {
            let mut data = packet_pair(123456);
            let mut broken = data[PACKET..].to_vec();
            if position == PACKET {
                broken.pop();
            } else {
                broken[position] = value;
            }
            assert_eq!(first_video(&broken), None);
            data.extend_from_slice(&broken);
            let before = data.clone();
            assert!(!translate(&mut data, 90));
            assert_eq!(data, before);
        }
    }
}
