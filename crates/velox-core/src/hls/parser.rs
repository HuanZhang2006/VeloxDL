use m3u8_rs::{KeyMethod, Playlist};
use url::Url;

use crate::error::{CoreError, Result};
use crate::hls::crypto::{iv_from_media_sequence, parse_hex_iv};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsKeySpec {
    pub uri: String,
    pub iv: [u8; 16],
}

#[derive(Debug, Clone)]
pub struct HlsSegment {
    pub index: usize,
    pub sequence: u64,
    pub uri: String,
    pub duration: f32,
    pub key: Option<HlsKeySpec>,
}

#[derive(Debug, Clone)]
pub enum ParsedPlaylist {
    Master {
        best_variant_uri: String,
        best_bandwidth: u64,
        variant_count: usize,
    },
    Media {
        media_sequence: u64,
        init_map_uri: Option<String>,
        segments: Vec<HlsSegment>,
    },
}

/// Resolve a potentially relative playlist/segment/key URI against a base playlist URL.
pub fn resolve_uri(base_url: &str, uri: &str) -> Result<String> {
    if uri.starts_with("http://") || uri.starts_with("https://") {
        return Ok(uri.to_string());
    }
    let base = Url::parse(base_url)
        .map_err(|e| CoreError::Hls(format!("invalid base playlist URL: {e}")))?;
    let joined = base
        .join(uri)
        .map_err(|e| CoreError::Hls(format!("failed to resolve relative URI '{uri}': {e}")))?;
    Ok(joined.into())
}

/// Parse raw M3U8 bytes into either a Master (auto-selecting highest bandwidth stream)
/// or Media playlist (with resolved URIs and per-segment inherited AES-128 key/IV).
pub fn parse_m3u8(base_url: &str, bytes: &[u8]) -> Result<ParsedPlaylist> {
    let playlist = m3u8_rs::parse_playlist_res(bytes)
        .map_err(|e| CoreError::Hls(format!("failed to parse M3U8 playlist: {e:?}")))?;

    match playlist {
        Playlist::MasterPlaylist(master) => {
            let best = master
                .variants
                .iter()
                .max_by_key(|v| v.bandwidth)
                .ok_or_else(|| {
                    CoreError::Hls("master playlist contains no variant streams".into())
                })?;
            let best_variant_uri = resolve_uri(base_url, &best.uri)?;
            Ok(ParsedPlaylist::Master {
                best_variant_uri,
                best_bandwidth: best.bandwidth,
                variant_count: master.variants.len(),
            })
        }
        Playlist::MediaPlaylist(media) => {
            let mut active_key_uri: Option<String> = None;
            let mut active_explicit_iv: Option<[u8; 16]> = None;
            let mut init_map_uri: Option<String> = None;
            let mut segments = Vec::with_capacity(media.segments.len());

            for (idx, seg) in media.segments.iter().enumerate() {
                let seq = media.media_sequence + (idx as u64);

                if init_map_uri.is_none() {
                    if let Some(map) = &seg.map {
                        init_map_uri = Some(resolve_uri(base_url, &map.uri)?);
                    }
                }

                if let Some(key) = &seg.key {
                    match &key.method {
                        KeyMethod::None => {
                            active_key_uri = None;
                            active_explicit_iv = None;
                        }
                        KeyMethod::AES128 => {
                            let raw_uri = key.uri.as_deref().ok_or_else(|| {
                                CoreError::Hls("AES-128 EXT-X-KEY missing URI".to_string())
                            })?;
                            active_key_uri = Some(resolve_uri(base_url, raw_uri)?);
                            active_explicit_iv = match key.iv.as_deref() {
                                Some(iv_str) => Some(parse_hex_iv(iv_str)?),
                                None => None,
                            };
                        }
                        other => {
                            return Err(CoreError::Hls(format!(
                                "unsupported HLS encryption method: {other:?}"
                            )));
                        }
                    }
                }

                let key_spec = active_key_uri.as_ref().map(|uri| HlsKeySpec {
                    uri: uri.clone(),
                    iv: active_explicit_iv.unwrap_or_else(|| iv_from_media_sequence(seq)),
                });

                segments.push(HlsSegment {
                    index: idx,
                    sequence: seq,
                    uri: resolve_uri(base_url, &seg.uri)?,
                    duration: seg.duration,
                    key: key_spec,
                });
            }

            Ok(ParsedPlaylist::Media {
                media_sequence: media.media_sequence,
                init_map_uri,
                segments,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_playlist_selects_highest_bandwidth_and_resolves_relative_uri() {
        let master = b"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360
low/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=5200000,RESOLUTION=1920x1080
high/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2400000,RESOLUTION=1280x720
https://cdn2.example.com/mid/index.m3u8
";
        let parsed = parse_m3u8("https://cdn.example.com/streams/master.m3u8", master).unwrap();
        match parsed {
            ParsedPlaylist::Master {
                best_variant_uri,
                best_bandwidth,
                variant_count,
            } => {
                assert_eq!(variant_count, 3);
                assert_eq!(best_bandwidth, 5_200_000);
                assert_eq!(
                    best_variant_uri,
                    "https://cdn.example.com/streams/high/index.m3u8"
                );
            }
            _ => panic!("expected master playlist"),
        }
    }

    #[test]
    fn media_playlist_inherits_aes128_key_and_computes_iv() {
        let media = b"#EXTM3U
#EXT-X-VERSION:3
#EXT-X-MEDIA-SEQUENCE:10
#EXT-X-TARGETDURATION:6
#EXT-X-KEY:METHOD=AES-128,URI=\"keys/k1.key\"
#EXTINF:6.0,
seg0.ts
#EXTINF:6.0,
https://other.example.com/seg1.ts
#EXT-X-KEY:METHOD=AES-128,URI=\"keys/k2.key\",IV=0x000000000000000000000000000000ff
#EXTINF:6.0,
seg2.ts
#EXT-X-ENDLIST
";
        let parsed = parse_m3u8("https://cdn.example.com/vod/index.m3u8", media).unwrap();
        match parsed {
            ParsedPlaylist::Media {
                media_sequence,
                segments,
                ..
            } => {
                assert_eq!(media_sequence, 10);
                assert_eq!(segments.len(), 3);
                assert_eq!(segments[0].uri, "https://cdn.example.com/vod/seg0.ts");
                assert_eq!(segments[1].uri, "https://other.example.com/seg1.ts");

                let k0 = segments[0].key.as_ref().unwrap();
                assert_eq!(k0.uri, "https://cdn.example.com/vod/keys/k1.key");
                assert_eq!(k0.iv, iv_from_media_sequence(10));

                let k1 = segments[1].key.as_ref().unwrap();
                assert_eq!(k1.uri, "https://cdn.example.com/vod/keys/k1.key");
                assert_eq!(k1.iv, iv_from_media_sequence(11));

                let k2 = segments[2].key.as_ref().unwrap();
                assert_eq!(k2.uri, "https://cdn.example.com/vod/keys/k2.key");
                assert_eq!(k2.iv[15], 0xff);
            }
            _ => panic!("expected media playlist"),
        }
    }
}
