use super::mp4_moov::probe_mp4_keyframes;
use super::FfmpegTools;
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Extracted container, video, and audio metadata for a media file.
#[derive(Clone, Debug)]
pub struct MediaInfo {
    pub path: PathBuf,
    pub file_name: String,
    pub container: String,
    pub file_size: u64,
    pub duration: f64,
    pub bit_rate: Option<u64>,

    /// Display width after applying container/stream rotation metadata.
    pub width: u32,
    /// Display height after applying container/stream rotation metadata.
    pub height: u32,
    /// Raw coded stream width output by `ffmpeg -noautorotate`.
    pub coded_width: u32,
    /// Raw coded stream height output by `ffmpeg -noautorotate`.
    pub coded_height: u32,
    /// Clockwise 90-degree rotation quarters (`0..=3`) derived from Display Matrix / `tags.rotate`.
    pub rotation_quarters: u8,
    pub fps: f64,
    pub video_codec: String,
    pub video_profile: Option<String>,
    pub pix_fmt: Option<String>,
    pub color_space: Option<String>,
    pub color_range: Option<String>,
    pub video_bitrate: Option<u64>,

    pub has_audio: bool,
    pub audio_codec: Option<String>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub audio_bitrate: Option<u64>,

    /// Sorted keyframe presentation timestamps (seconds) parsed directly from MP4/MOV container tables.
    pub keyframes: Vec<f64>,
}

impl MediaInfo {
    /// Short resolution badge text like `4K`, `1080p`, or `720p` without heap allocation for standard tiers.
    pub fn resolution_badge(&self) -> std::borrow::Cow<'static, str> {
        use std::borrow::Cow;
        let short_side = self.width.min(self.height);
        let long_side = self.width.max(self.height);
        if short_side >= 4320 || long_side >= 7680 {
            Cow::Borrowed("8K")
        } else if short_side >= 2160 || long_side >= 3840 {
            Cow::Borrowed("4K")
        } else {
            match short_side {
                1440..=2159 => Cow::Borrowed("1440p"),
                1000..=1439 => Cow::Borrowed("1080p"),
                700..=999 => Cow::Borrowed("720p"),
                480..=699 => Cow::Borrowed("480p"),
                _ => Cow::Owned(format!("{short_side}p")),
            }
        }
    }

    /// Return native coded video dimensions (`coded_width x coded_height`) when they fit within
    /// `max_w x max_h` (e.g. GPU max texture limit), only scaling down proportionally when the
    /// coded frame exceeds hardware limits.
    pub fn decode_dimensions(&self, max_w: u32, max_h: u32) -> (u32, u32) {
        let src_w = if self.coded_width > 0 {
            self.coded_width
        } else {
            self.width
        };
        let src_h = if self.coded_height > 0 {
            self.coded_height
        } else {
            self.height
        };
        if src_w == 0 || src_h == 0 {
            return (640, 360);
        }
        if src_w <= max_w && src_h <= max_h {
            return (src_w, src_h);
        }
        let scale_w = max_w as f64 / src_w as f64;
        let scale_h = max_h as f64 / src_h as f64;
        let scale = scale_w.min(scale_h).min(1.0);
        let mut w = (src_w as f64 * scale).round() as u32;
        let mut h = (src_h as f64 * scale).round() as u32;
        // Ensure even dimensions when downscaling via FFmpeg scale filter
        w = (w & !1).max(2);
        h = (h & !1).max(2);
        (w, h)
    }
}

#[derive(Deserialize)]
struct FfprobeOutput {
    format: Option<FfprobeFormat>,
    streams: Option<Vec<FfprobeStream>>,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    format_name: Option<String>,
    duration: Option<String>,
    size: Option<String>,
    bit_rate: Option<String>,
}

fn deserialize_opt_f64_num_or_str<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum NumOrStr {
        Num(f64),
        Str(String),
    }

    Ok(match Option::<NumOrStr>::deserialize(deserializer)? {
        Some(NumOrStr::Num(v)) => v.is_finite().then_some(v),
        Some(NumOrStr::Str(s)) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        None => None,
    })
}

#[derive(Deserialize)]
pub(super) struct FfprobeSideData {
    #[serde(default, deserialize_with = "deserialize_opt_f64_num_or_str")]
    rotation: Option<f64>,
}

#[derive(Deserialize)]
pub(super) struct FfprobeStreamTags {
    rotate: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct FfprobeStream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    profile: Option<String>,
    pix_fmt: Option<String>,
    color_space: Option<String>,
    color_range: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    r_frame_rate: Option<String>,
    avg_frame_rate: Option<String>,
    bit_rate: Option<String>,
    sample_rate: Option<String>,
    channels: Option<u32>,
    duration: Option<String>,
    side_data_list: Option<Vec<FfprobeSideData>>,
    tags: Option<FfprobeStreamTags>,
}

impl FfprobeStream {
    /// Clockwise 90-degree rotation quarters (`0..=3`) needed to display the raw coded frame upright.
    /// - `side_data_list[].rotation` in FFmpeg Display Matrix is counter-clockwise (CCW) degrees, so `-deg` is CW.
    /// - Legacy `tags.rotate` is clockwise (CW) degrees.
    pub(super) fn clockwise_rotation_quarters(&self) -> u8 {
        let cw_deg = if let Some(ccw_deg) = self
            .side_data_list
            .as_deref()
            .and_then(|list| list.iter().find_map(|sd| sd.rotation))
        {
            -ccw_deg
        } else if let Some(tag_cw_deg) = self
            .tags
            .as_ref()
            .and_then(|t| t.rotate.as_deref())
            .and_then(|s| s.trim().parse::<f64>().ok())
        {
            tag_cw_deg
        } else {
            return 0;
        };

        let quarters = ((cw_deg / 90.0).round() as i32).rem_euclid(4);
        quarters as u8
    }
}

/// Inspect a media file with `ffprobe`.
pub fn probe_media(tools: &FfmpegTools, path: &Path) -> Result<MediaInfo, String> {
    if !path.is_file() {
        return Err(format!("File not found: {}", path.display()));
    }

    let output = tools
        .command_ffprobe()
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("Failed to run ffprobe: {e}"))?;

    if !output.status.success() {
        return Err("ffprobe could not read this file. It may be corrupted or unsupported.".into());
    }

    let parsed: FfprobeOutput = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Failed to parse ffprobe metadata: {e}"))?;

    let streams = parsed.streams.unwrap_or_default();
    let video = streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("video"))
        .ok_or_else(|| "No video stream found in this file.".to_string())?;
    let audio = streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("audio"));

    let format = parsed.format.as_ref();
    let duration = format
        .and_then(|f| f.duration.as_deref())
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| video.duration.as_deref().and_then(|s| s.parse::<f64>().ok()))
        .unwrap_or(0.0)
        .max(0.0);

    let file_size = format
        .and_then(|f| f.size.as_deref())
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| std::fs::metadata(path).ok().map(|m| m.len()))
        .unwrap_or(0);

    let bit_rate = format
        .and_then(|f| f.bit_rate.as_deref())
        .and_then(|s| s.parse::<u64>().ok());

    let fps = video
        .avg_frame_rate
        .as_deref()
        .and_then(parse_fraction)
        .filter(|&v| v > 0.5 && v <= 240.0)
        .or_else(|| video.r_frame_rate.as_deref().and_then(parse_fraction))
        .filter(|&v| v > 0.5 && v <= 240.0)
        .unwrap_or(30.0);

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Untitled".to_string());

    let container = format
        .and_then(|f| f.format_name.as_deref())
        .map(|s| s.to_uppercase())
        .unwrap_or_else(|| "UNKNOWN".to_string());

    let coded_width = video.width.unwrap_or(0);
    let coded_height = video.height.unwrap_or(0);
    let rotation_quarters = video.clockwise_rotation_quarters();
    let (width, height) = if rotation_quarters % 2 == 1 {
        (coded_height, coded_width)
    } else {
        (coded_width, coded_height)
    };

    Ok(MediaInfo {
        path: path.to_path_buf(),
        file_name,
        container,
        file_size,
        duration,
        bit_rate,
        width,
        height,
        coded_width,
        coded_height,
        rotation_quarters,
        fps,
        video_codec: video
            .codec_name
            .clone()
            .unwrap_or_else(|| "unknown".into())
            .to_uppercase(),
        video_profile: video.profile.clone(),
        pix_fmt: video.pix_fmt.clone(),
        color_space: video.color_space.clone(),
        color_range: video.color_range.clone(),
        video_bitrate: video
            .bit_rate
            .as_deref()
            .and_then(|s| s.parse::<u64>().ok()),
        has_audio: audio.is_some(),
        audio_codec: audio
            .and_then(|a| a.codec_name.clone())
            .map(|s| s.to_uppercase()),
        sample_rate: audio
            .and_then(|a| a.sample_rate.as_deref())
            .and_then(|s| s.parse::<u32>().ok()),
        channels: audio.and_then(|a| a.channels),
        audio_bitrate: audio
            .and_then(|a| a.bit_rate.as_deref())
            .and_then(|s| s.parse::<u64>().ok()),
        keyframes: probe_mp4_keyframes(path).unwrap_or_default(),
    })
}

pub(super) fn parse_fraction(s: &str) -> Option<f64> {
    if let Some((num, den)) = s.split_once('/') {
        let n = num.parse::<f64>().ok()?;
        let d = den.parse::<f64>().ok()?;
        if d > 0.0 {
            Some(n / d)
        } else {
            None
        }
    } else {
        s.parse::<f64>().ok()
    }
}
