//! Translate a validated playlist to relative, opaque stream paths and validate transport packets.

use crate::{diagnostics, timing::PACKET};
use anyhow::{Context, Result, bail, ensure};
use flate2::read::MultiGzDecoder;
use png::{ColorType, Decoder, Transformations};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::LazyLock;
use url::Url;

static MEDIA_HOST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^(?:(?:[a-z0-9-]+\.)*(?:tiktokcdn(?:-us|-eu)?|embedse)\.com|images-wixmp-7ef3383b5fd80a9f5a5cc686\.wixmp\.com)$"
).unwrap()
});

fn resolve(base: &Url, line: &str, suffix: &str) -> Result<String> {
    let url = base.join(line)?;
    let host = url.host_str().unwrap_or_default();
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !MEDIA_HOST.is_match(host)
    {
        diagnostics::report("Unsupported media host", url.as_str());
        bail!("Unexpected media URI");
    }
    if suffix == ".m3u8" && host != "hs.embedse.com" {
        diagnostics::report("Unsupported playlist host", url.as_str());
        bail!("Unexpected playlist host");
    }
    ensure!(
        suffix != ".ts" || !url.path().to_ascii_lowercase().ends_with(".m3u8"),
        "Nested media playlist"
    );
    Ok(url.into())
}

/// Preserve the order of segments and variants in the body. The map is for lookup only.
pub fn playlist(data: &[u8], base: &str, scope: &str) -> Result<(String, HashMap<String, String>)> {
    let base = Url::parse(base)?;
    let content = std::str::from_utf8(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data))?;
    let mut lines = content.lines();
    ensure!(lines.next() == Some("#EXTM3U"), "Expected an HLS playlist");
    let mut output = String::from("#EXTM3U\n");
    let mut links = HashMap::new();
    let mut suffix = "";
    let mut pending = None;
    let mut sequence: Option<u64> = None;
    let mut timestamp = "";
    let mut line_number = 0u64;
    let mut previous = scope.to_owned();
    for line in lines.map(str::trim).filter(|s| !s.is_empty()) {
        if line.starts_with('#') {
            let (tag, arg) = line.split_once(':').unwrap_or((line, ""));
            if !tag.starts_with("#EXT") {
                continue;
            }
            ensure!(
                tag == "#EXTINF" || !arg.to_ascii_uppercase().contains("URI="),
                "Embedded URI unsupported"
            );
            match tag {
                "#EXTINF" | "#EXT-X-STREAM-INF" => {
                    let kind = if tag == "#EXTINF" { ".ts" } else { ".m3u8" };
                    ensure!(
                        !arg.is_empty()
                            && pending.is_none()
                            && (suffix.is_empty() || suffix == kind),
                        "Invalid or mixed playlist"
                    );
                    suffix = kind;
                    pending = Some(line);
                }
                "#EXT-X-MEDIA-SEQUENCE" => {
                    ensure!(
                        links.is_empty()
                            && sequence.is_none()
                            && arg.bytes().all(|c| c.is_ascii_digit()),
                        "Invalid media sequence"
                    );
                    sequence = Some(arg.parse()?);
                }
                "#EXT-X-PROGRAM-DATE-TIME" => timestamp = arg,
                "#EXT-X-VERSION"
                | "#EXT-X-INDEPENDENT-SEGMENTS"
                | "#EXT-X-TARGETDURATION"
                | "#EXT-X-PLAYLIST-TYPE"
                | "#EXT-X-ENDLIST"
                | "#EXT-X-DISCONTINUITY"
                | "#EXT-X-DISCONTINUITY-SEQUENCE" => {}
                _ => bail!("Unsupported HLS tag"),
            }
            output.push_str(line);
        } else {
            let info = pending.take().context("Missing segment or variant tag")?;
            let url = resolve(&base, line, suffix)?;
            // Signed URLs can change every reload. Key names to the scoped media sequence
            // when possible, never to a segment's position in a sliding window.
            let name = match (scope.is_empty(), suffix, sequence) {
                (false, ".m3u8", _) => local_name(&format!("{scope}:{line_number}:{info}"), suffix),
                (false, ".ts", Some(base)) => {
                    let n = base
                        .checked_add(line_number)
                        .context("Media sequence overflow")?;
                    // The spelling of the duration does not identify a new live edge.
                    let arg = info.trim_start_matches("#EXTINF:");
                    let (seconds, title) = arg.split_once(',').unwrap_or((arg, ""));
                    let duration = seconds.parse::<f64>()?;
                    local_name(
                        &format!("{scope}:{n}:{timestamp}:#EXTINF:{duration},{title}"),
                        suffix,
                    )
                }
                (_, ".ts", None) => {
                    previous = unnumbered_name(&previous, &url);
                    previous.clone()
                }
                _ => local_name(&url, suffix),
            };
            output.push_str(&name);
            links.insert(name, url);
            timestamp = "";
            line_number += 1;
        }
        output.push('\n');
    }
    ensure!(pending.is_none() && !links.is_empty(), "Missing media URI");
    Ok((output, links))
}

fn local_name(identity: &str, suffix: &str) -> String {
    format!("{:x}{suffix}", Sha256::digest(identity.as_bytes()))
}

// A playlist can use one upstream URL at several different playback times.
// Chain the names so a new occurrence gets its own local clock and cursor.
pub(crate) fn unnumbered_name(previous: &str, url: &str) -> String {
    local_name(&format!("{previous}:{url}"), ".ts")
}

// Match Pillow's Image.MAX_IMAGE_PIXELS on the original worker (Pillow 13, RGB).
const MAX_PIXELS: usize = 89_478_485;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

fn length_at(data: &[u8], offset: usize) -> Result<usize> {
    let bytes = data
        .get(offset..offset + 4)
        .context("Missing media length")?;
    Ok(u32::from_be_bytes(bytes.try_into()?) as usize)
}

fn png_payload(data: &[u8], budget: usize) -> Result<Vec<u8>> {
    // Some segments sit after a single-pixel IDAT and before the IEND trailer.
    if data.get(16..24) == Some(b"\0\0\0\x01\0\0\0\x01")
        && data.get(37..41) == Some(b"IDAT")
        && &data[data.len() - 8..data.len() - 4] == b"IEND"
    {
        let start = 45usize
            .checked_add(length_at(data, 33)?)
            .context("Invalid IDAT length")?;
        if let Some(payload) = data.get(start..data.len() - 12)
            && payload.first() == Some(&0x47)
        {
            return Ok(payload.to_vec());
        }
    }
    let mut decoder = Decoder::new(Cursor::new(data));
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let (width, height) = reader.info().size();
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .context("Image too large")?;
    ensure!(pixels <= budget, "Image exceeds pixel budget");
    let mut rgb = vec![0; reader.output_buffer_size().context("Image too large")?];
    let frame = reader.next_frame(&mut rgb)?;
    rgb.truncate(frame.buffer_size());
    match frame.color_type {
        ColorType::Rgb => (),
        ColorType::Rgba => {
            for i in 0..rgb.len() / 4 {
                rgb.copy_within(4 * i..4 * i + 3, 3 * i);
            }
            rgb.truncate(rgb.len() / 4 * 3);
        }
        ColorType::Grayscale | ColorType::GrayscaleAlpha => {
            rgb = rgb
                .chunks_exact(frame.color_type.samples())
                .flat_map(|pixel| [pixel[0]; 3])
                .collect();
        }
        ColorType::Indexed => bail!("Unexpanded image palette"),
    }

    let raw = rgb.starts_with(b"KWP1");
    let offset = if raw { 4 } else { 8 };
    let size = length_at(&rgb, offset)?;
    let payload = rgb
        .get(offset + 4..)
        .and_then(|tail| tail.get(..size))
        .filter(|p| !p.is_empty())
        .context("Invalid media length")?;
    if raw {
        return Ok(payload.to_vec());
    }
    let mut decoded = Vec::new();
    let max = budget * 3;
    MultiGzDecoder::new(payload)
        .take(max as u64 + 1)
        .read_to_end(&mut decoded)?;
    ensure!(decoded.len() <= max, "Media exceeds RGB budget");
    Ok(decoded)
}

pub(crate) fn valid_ts(data: &[u8]) -> bool {
    !data.is_empty()
        && data.len().is_multiple_of(PACKET)
        && data.iter().step_by(PACKET).all(|&b| b == 0x47)
}

pub fn transport_stream(data: Vec<u8>) -> Result<Vec<u8>> {
    let stream = if data.starts_with(PNG_SIGNATURE) {
        png_payload(&data, MAX_PIXELS)?
    } else {
        data
    };
    ensure!(valid_ts(&stream), "Invalid MPEG transport stream");
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    const BASE: &str = "https://hs.embedse.com/live/main.m3u8";
    const WIX: &str = "images-wixmp-7ef3383b5fd80a9f5a5cc686.wixmp.com";

    fn media(uri: &str) -> Result<(String, HashMap<String, String>)> {
        playlist(
            format!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:42\n#EXTINF:4,\n{uri}\n").as_bytes(),
            BASE,
            "index.m3u8",
        )
    }

    #[test]
    fn stable_scoped_names_and_ordered_variants() {
        let (body, links) = media("https://a.tiktokcdn-us.com/image?x=1&y=2").unwrap();
        let name = body.lines().last().unwrap();
        assert_eq!(links[name], "https://a.tiktokcdn-us.com/image?x=1&y=2");
        assert_eq!(
            body,
            media("https://p16.tiktokcdn-eu.com/other?new").unwrap().0
        );
        assert_eq!(body, media(&format!("https://{WIX}:443/image")).unwrap().0);
        assert!(name.ends_with(".ts"));
        assert!(body.contains("#EXT-X-MEDIA-SEQUENCE:42\n"));
        let data = b"\xef\xbb\xbf#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nlow/a.m3u8?s=1\n\
            #EXT-X-STREAM-INF:BANDWIDTH=2\nhigh/a.m3u8\n";
        let (body, links) = playlist(data, BASE, "index.m3u8").unwrap();
        let first = body.lines().nth(2).unwrap();
        assert!(first.ends_with(".m3u8"));
        assert_eq!(links[first], "https://hs.embedse.com/live/low/a.m3u8?s=1");
        assert_eq!(links.len(), 2);
    }

    #[test]
    fn title_text_and_duration_formatting_leave_media_playable() {
        let entry = |seq, duration| {
            let body = format!(
                "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:{seq}\n#EXTINF:{duration},URI=opening\na.ts\n"
            );
            let (local, _) = playlist(body.as_bytes(), BASE, "index.m3u8").unwrap();
            assert!(local.contains(&format!("#EXTINF:{duration},URI=opening\n")));
            local.lines().last().unwrap().to_owned()
        };
        assert_eq!(entry(42, "4"), entry(42, "4.0"));
        assert_ne!(entry(42, "4"), entry(43, "4"));
        assert_ne!(entry(42, "4"), entry(42, "4.5"));
    }

    #[test]
    fn requires_supported_hosts_and_unambiguous_media() {
        for uri in [
            "http://a.tiktokcdn.com/a",
            "https://tiktokcdn.com.evil.invalid/a",
            "//127.0.0.1/a",
            "//notembedse.com/a",
            "//example.org@a.embedse.com/a",
            "//hs.embedse.com:1234/a",
            "file:///a.ts",
            "other.m3u8",
            "",
            "#EXTINF:1,\na.ts",
            "#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\na.ts",
            "#EXT-X-MAP:URI=\"init\"\na.ts",
            "#EXT-X-STREAM-INF:BANDWIDTH=1\nother.m3u8",
            "#EXT-X-BYTERANGE:20\na.ts",
        ] {
            assert!(media(uri).is_err(), "{uri}");
        }
        assert!(media(&format!("https://other.{WIX}/image")).is_err());
        let master = format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nhttps://{WIX}/a.m3u8");
        assert!(playlist(master.as_bytes(), BASE, "").is_err());
        assert!(playlist(b"<html>", BASE, "").is_err());
    }

    fn png(mut data: Vec<u8>) -> Vec<u8> {
        data.resize(data.len().div_ceil(3) * 3, 0);
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, (data.len() / 3) as u32, 1);
        encoder.set_color(ColorType::Rgb);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&data)
            .unwrap();
        bytes
    }

    fn wrap(prefix: &[u8], data: &[u8]) -> Vec<u8> {
        png([prefix, &(data.len() as u32).to_be_bytes(), data].concat())
    }

    #[test]
    fn raw_and_three_image_encodings() {
        let mut packet = vec![0; PACKET];
        packet[0] = 0x47;
        let raw = packet.repeat(3);
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(&raw).unwrap();
        let compressed = wrap(b"abcdefgh", &gzip.finish().unwrap());
        let mut pixel = png(vec![0; 3]);
        pixel.splice(pixel.len() - 12..pixel.len() - 12, raw.clone());
        assert!(png_payload(&compressed, raw.len() / 3 - 1).is_err());
        for data in [raw.clone(), wrap(b"KWP1", &raw), compressed, pixel] {
            assert_eq!(transport_stream(data).unwrap(), raw);
        }
        for data in [
            Vec::new(),
            PNG_SIGNATURE.to_vec(),
            raw[1..].to_vec(),
            [packet, vec![0; PACKET]].concat(),
            wrap(b"KWP1", &[0; PACKET]),
            wrap(b"abcdefgh", b"not gzip"),
        ] {
            assert!(transport_stream(data).is_err());
        }
    }
}
