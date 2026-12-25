use std::path::Path;

/// Parse exact video keyframe presentation timestamps (in seconds) directly from an MP4/MOV/M4V
/// `moov` atom (`mvhd`, `trak`, `elst`, `mdhd`, `stts`, `ctts`, `stss`), skipping `mdat` via `Seek`
/// so even multi-gigabyte 4K files finish in under a millisecond.
pub fn probe_mp4_keyframes(path: &Path) -> Option<Vec<f64>> {
    use std::io::{Read, Seek, SeekFrom};

    const MAX_MOOV_BYTES: u64 = 64 * 1024 * 1024;

    let mut file = std::fs::File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let mut pos = 0_u64;
    let mut moov_buf: Option<Vec<u8>> = None;

    while pos + 8 <= file_len {
        file.seek(SeekFrom::Start(pos)).ok()?;
        let mut hdr = [0_u8; 8];
        file.read_exact(&mut hdr).ok()?;
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let fourcc = [hdr[4], hdr[5], hdr[6], hdr[7]];

        let (hdr_len, box_size) = if size32 == 1 {
            if pos + 16 > file_len {
                break;
            }
            let mut ext = [0_u8; 8];
            file.read_exact(&mut ext).ok()?;
            (16_u64, u64::from_be_bytes(ext))
        } else if size32 == 0 {
            (8_u64, file_len - pos)
        } else if size32 >= 8 {
            (8_u64, size32)
        } else {
            break;
        };

        if box_size < hdr_len || pos.saturating_add(box_size) > file_len {
            break;
        }

        if &fourcc == b"moov" {
            let payload_len = box_size - hdr_len;
            if payload_len > MAX_MOOV_BYTES {
                return None;
            }
            let mut buf = vec![0_u8; payload_len as usize];
            file.read_exact(&mut buf).ok()?;
            moov_buf = Some(buf);
            break;
        }

        pos += box_size;
    }

    let moov = moov_buf?;
    parse_moov_video_keyframes(&moov)
}

fn iter_mp4_boxes(mut slice: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        if slice.len() < 8 {
            slice = &[];
            return None;
        }
        let size32 = u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as usize;
        let fourcc = [slice[4], slice[5], slice[6], slice[7]];
        let (hdr_len, total_len) = if size32 == 1 {
            if slice.len() < 16 {
                slice = &[];
                return None;
            }
            let size64 = u64::from_be_bytes([
                slice[8], slice[9], slice[10], slice[11], slice[12], slice[13], slice[14],
                slice[15],
            ]);
            let Ok(sz) = usize::try_from(size64) else {
                slice = &[];
                return None;
            };
            (16, sz)
        } else if size32 == 0 {
            (8, slice.len())
        } else if size32 >= 8 {
            (8, size32)
        } else {
            slice = &[];
            return None;
        };

        if total_len < hdr_len || total_len > slice.len() {
            slice = &[];
            return None;
        }

        let payload = &slice[hdr_len..total_len];
        slice = &slice[total_len..];
        Some((fourcc, payload))
    })
}

fn find_mp4_box<'a>(parent: &'a [u8], target: &[u8; 4]) -> Option<&'a [u8]> {
    iter_mp4_boxes(parent)
        .find(|(fourcc, _)| fourcc == target)
        .map(|(_, data)| data)
}

fn parse_timescale_box(data: &[u8]) -> Option<u32> {
    let version = *data.first()?;
    let offset = if version == 0 {
        12
    } else if version == 1 {
        20
    } else {
        return None;
    };
    let bytes = data.get(offset..offset + 4)?;
    let ts = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    (ts > 0).then_some(ts)
}

pub(super) fn parse_moov_video_keyframes(moov: &[u8]) -> Option<Vec<f64>> {
    let movie_timescale = find_mp4_box(moov, b"mvhd")
        .and_then(parse_timescale_box)
        .unwrap_or(1000);

    for (fourcc, trak) in iter_mp4_boxes(moov) {
        if &fourcc != b"trak" {
            continue;
        }
        let Some(mdia) = find_mp4_box(trak, b"mdia") else {
            continue;
        };
        let is_video = find_mp4_box(mdia, b"hdlr")
            .and_then(|h| h.get(8..12))
            .is_some_and(|t| t == b"vide");
        if !is_video {
            continue;
        }

        let media_timescale = find_mp4_box(mdia, b"mdhd").and_then(parse_timescale_box)?;
        let stbl = find_mp4_box(mdia, b"minf").and_then(|m| find_mp4_box(m, b"stbl"))?;
        let stts = find_mp4_box(stbl, b"stts")?;
        let stss = find_mp4_box(stbl, b"stss")?;

        let (empty_delay_sec, media_start_ticks) = find_mp4_box(trak, b"edts")
            .and_then(|edts| find_mp4_box(edts, b"elst"))
            .map(|elst| parse_elst_offset(elst, movie_timescale))
            .unwrap_or((0.0, 0));

        return parse_stbl_keyframes(
            stts,
            find_mp4_box(stbl, b"ctts"),
            stss,
            media_timescale,
            empty_delay_sec,
            media_start_ticks,
        );
    }

    None
}

fn parse_elst_offset(elst: &[u8], movie_timescale: u32) -> (f64, i64) {
    if elst.len() < 8 {
        return (0.0, 0);
    }
    let version = elst[0];
    let count = u32::from_be_bytes([elst[4], elst[5], elst[6], elst[7]]) as usize;
    let mut cursor = 8_usize;
    let mut empty_delay_sec = 0.0_f64;

    for _ in 0..count.min(16) {
        let (seg_dur, media_time) = if version == 0 {
            let Some(b) = elst.get(cursor..cursor + 12) else {
                break;
            };
            cursor += 12;
            (
                u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64,
                i32::from_be_bytes([b[4], b[5], b[6], b[7]]) as i64,
            )
        } else if version == 1 {
            let Some(b) = elst.get(cursor..cursor + 20) else {
                break;
            };
            cursor += 20;
            (
                u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
                i64::from_be_bytes([
                    b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15],
                ]),
            )
        } else {
            break;
        };

        if media_time < 0 {
            if movie_timescale > 0 {
                empty_delay_sec += seg_dur as f64 / movie_timescale as f64;
            }
        } else {
            return (empty_delay_sec, media_time);
        }
    }

    (empty_delay_sec, 0)
}

fn parse_stbl_keyframes(
    stts: &[u8],
    ctts: Option<&[u8]>,
    stss: &[u8],
    media_timescale: u32,
    empty_delay_sec: f64,
    media_start_ticks: i64,
) -> Option<Vec<f64>> {
    if stts.len() < 8 || stss.len() < 8 || media_timescale == 0 {
        return None;
    }

    let stss_count = u32::from_be_bytes([stss[4], stss[5], stss[6], stss[7]]) as usize;
    if stss_count == 0 || stss.len() < 8 + stss_count.saturating_mul(4) {
        return None;
    }
    let mut sync_samples = Vec::with_capacity(stss_count);
    for chunk in stss[8..8 + stss_count * 4].chunks_exact(4) {
        let s = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if s >= 1 {
            sync_samples.push(s);
        }
    }
    if sync_samples.is_empty() {
        return None;
    }
    sync_samples.sort_unstable();
    sync_samples.dedup();

    let stts_count = u32::from_be_bytes([stts[4], stts[5], stts[6], stts[7]]) as usize;
    if stts_count == 0 || stts.len() < 8 + stts_count.saturating_mul(8) {
        return None;
    }
    let stts_bytes = &stts[8..8 + stts_count * 8];

    let (ctts_ver, ctts_bytes): (u8, &[u8]) = match ctts {
        Some(c) if c.len() >= 8 => {
            let cnt = u32::from_be_bytes([c[4], c[5], c[6], c[7]]) as usize;
            if cnt > 0 && c.len() >= 8 + cnt.saturating_mul(8) {
                (c[0], &c[8..8 + cnt * 8])
            } else {
                (0, &[])
            }
        }
        _ => (0, &[]),
    };

    let read_stts_entry = |idx: usize| -> Option<(u32, i64)> {
        let b = stts_bytes.get(idx * 8..idx * 8 + 8)?;
        let cnt = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        let delta = u32::from_be_bytes([b[4], b[5], b[6], b[7]]) as i64;
        Some((cnt, delta))
    };

    let read_ctts_entry = |idx: usize| -> Option<(u32, i64)> {
        let b = ctts_bytes.get(idx * 8..idx * 8 + 8)?;
        let cnt = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        let off = if ctts_ver == 0 {
            u32::from_be_bytes([b[4], b[5], b[6], b[7]]) as i64
        } else {
            i32::from_be_bytes([b[4], b[5], b[6], b[7]]) as i64
        };
        Some((cnt, off))
    };

    // Walk run-length STTS/CTTS tables in O(runs + keyframes) time.
    let mut stts_idx = 0_usize;
    let (mut stts_rem, mut stts_delta) = read_stts_entry(0)?;
    while stts_rem == 0 {
        stts_idx += 1;
        (stts_rem, stts_delta) = read_stts_entry(stts_idx)?;
    }

    let mut ctts_idx = 0_usize;
    let (mut ctts_rem, mut ctts_off) = read_ctts_entry(0).unwrap_or((u32::MAX, 0));
    while ctts_rem == 0 {
        ctts_idx += 1;
        (ctts_rem, ctts_off) = read_ctts_entry(ctts_idx).unwrap_or((u32::MAX, 0));
    }

    let mut cur_sample: u32 = 1;
    let mut cur_dts: i64 = 0;
    let ts_f64 = media_timescale as f64;
    let mut keyframes = Vec::with_capacity(sync_samples.len());

    for target_sample in sync_samples {
        while cur_sample < target_sample {
            let need = target_sample - cur_sample;
            let step = need.min(stts_rem).min(ctts_rem);
            if step == 0 {
                return (!keyframes.is_empty()).then_some(keyframes);
            }
            cur_dts += (step as i64) * stts_delta;
            cur_sample += step;
            stts_rem -= step;
            while stts_rem == 0 {
                stts_idx += 1;
                if let Some((rem, delta)) = read_stts_entry(stts_idx) {
                    stts_rem = rem;
                    stts_delta = delta;
                } else {
                    break;
                }
            }
            if ctts_rem != u32::MAX {
                ctts_rem -= step;
                while ctts_rem == 0 {
                    ctts_idx += 1;
                    if let Some((rem, off)) = read_ctts_entry(ctts_idx) {
                        ctts_rem = rem;
                        ctts_off = off;
                    } else {
                        ctts_rem = u32::MAX;
                        ctts_off = 0;
                        break;
                    }
                }
            }
        }

        let pts_ticks = cur_dts + ctts_off - media_start_ticks;
        let pts_secs = (empty_delay_sec + (pts_ticks as f64 / ts_f64)).max(0.0);
        keyframes.push(pts_secs);
    }

    keyframes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    keyframes.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    Some(keyframes)
}
