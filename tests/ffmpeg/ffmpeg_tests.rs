use super::discovery::*;
use super::mp4_moov::probe_mp4_keyframes;
use super::probe::*;
use super::*;
use std::path::PathBuf;

#[test]
fn test_parse_fraction() {
    assert_eq!(parse_fraction("30000/1001").map(|v| (v * 100.0).round()), Some(2997.0));
    assert_eq!(parse_fraction("24/1"), Some(24.0));
    assert_eq!(parse_fraction("60"), Some(60.0));
    assert_eq!(parse_fraction("30/0"), None);
}

#[test]
fn test_build_atempo_filter() {
    assert_eq!(build_atempo_filter(1.0), "atempo=1.0000");
    assert_eq!(build_atempo_filter(1.5), "atempo=1.5000");
    assert_eq!(build_atempo_filter(0.25), "atempo=0.5,atempo=0.5000");
    assert_eq!(build_atempo_filter(3.0), "atempo=2.0,atempo=1.5000");
}

#[test]
fn test_decode_dimensions_preserves_aspect_and_even() {
    let info = MediaInfo {
        path: PathBuf::from("test.mp4"),
        file_name: "test.mp4".into(),
        container: "MP4".into(),
        file_size: 0,
        duration: 10.0,
        bit_rate: None,
        width: 1080,
        height: 1920,
        coded_width: 1920,
        coded_height: 1080,
        rotation_quarters: 1,
        fps: 30.0,
        video_codec: "H264".into(),
        video_profile: None,
        pix_fmt: None,
        color_space: None,
        color_range: None,
        video_bitrate: None,
        has_audio: true,
        audio_codec: Some("AAC".into()),
        sample_rate: Some(48000),
        channels: Some(2),
        audio_bitrate: None,
        keyframes: Vec::new(),
    };
    assert_eq!(info.decode_dimensions(1280, 720), (1280, 720));
    assert_eq!(info.decode_dimensions(640, 360), (640, 360));
    assert_eq!(info.decode_dimensions(2560, 1440), (1920, 1080));
    assert_eq!(info.resolution_badge(), "1080p");

    // Verify ffprobe Display Matrix (CCW number/string) vs tags.rotate (CW) conversion.
    let s_ccw_str: FfprobeStream = serde_json::from_str(
        r#"{"side_data_list":[{"rotation":"-90"}]}"#,
    )
    .unwrap();
    assert_eq!(s_ccw_str.clockwise_rotation_quarters(), 1);

    let s_ccw_num: FfprobeStream = serde_json::from_str(
        r#"{"side_data_list":[{"rotation":90.0}]}"#,
    )
    .unwrap();
    assert_eq!(s_ccw_num.clockwise_rotation_quarters(), 3);

    let s_tag: FfprobeStream = serde_json::from_str(
        r#"{"tags":{"rotate":"90"}}"#,
    )
    .unwrap();
    assert_eq!(s_tag.clockwise_rotation_quarters(), 1);
}

#[test]
fn test_ffmpeg_probe_and_decode_sample_mp4() {
    let Some(tools) = FfmpegTools::discover() else {
        return;
    };
    let sample = std::env::temp_dir().join("simple_video_player_test.mp4");

    // Generate a 1-second 320x180 24fps H.264 + AAC test MP4
    let status = tools
        .command_ffmpeg()
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=1:size=320x180:rate=24",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
        ])
        .arg(&sample)
        .status()
        .expect("ffmpeg failed to generate test mp4");
    assert!(status.success());

    let info = probe_media(&tools, &sample).expect("probe_media failed");
    assert_eq!(info.width, 320);
    assert_eq!(info.height, 180);
    assert_eq!((info.coded_width, info.coded_height), (320, 180));
    assert_eq!(info.rotation_quarters, 0);
    assert_eq!(info.video_codec, "H264");
    assert!(info.has_audio);
    assert_eq!(info.audio_codec.as_deref(), Some("AAC"));
    assert!(info.duration > 0.8 && info.duration < 1.3);

    // Verify raw RGBA frame extraction matches expected size
    let out = tools
        .command_ffmpeg()
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(&sample)
        .args(["-frames:v", "1", "-an", "-vf", "scale=160:90:flags=bilinear", "-pix_fmt", "rgba", "-f", "rawvideo", "-"])
        .output()
        .expect("ffmpeg raw frame decode failed");
    assert!(out.status.success());
    assert_eq!(out.stdout.len(), 160 * 90 * 4);

    // Verify audio PCM extraction with atempo speed filter
    let audio = tools
        .command_ffmpeg()
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(&sample)
        .args(["-vn", "-af", &build_atempo_filter(1.5), "-f", "s16le", "-ac", "2", "-ar", "48000", "-"])
        .output()
        .expect("ffmpeg audio decode failed");
    assert!(audio.status.success());
    assert!(audio.stdout.len() > 10_000);

    assert!(!info.keyframes.is_empty());
    assert!((info.keyframes[0] - 0.0).abs() < 1e-4);

    let _ = std::fs::remove_file(&sample);

    // Multi-GOP H.264 with B-frames (`-g 24 -sc_threshold 0` at 24fps -> keyframes at 0s, 1s, 2s)
    let gop_sample = std::env::temp_dir().join("simple_video_player_gop_test.mp4");
    let gop_status = tools
        .command_ffmpeg()
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=3:size=320x180:rate=24",
            "-c:v",
            "libx264",
            "-g",
            "24",
            "-sc_threshold",
            "0",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&gop_sample)
        .status()
        .expect("ffmpeg failed to generate multi-GOP test mp4");
    assert!(gop_status.success());

    let kfs = probe_mp4_keyframes(&gop_sample).expect("MP4 keyframe parse failed");
    assert_eq!(kfs.len(), 3);
    assert!((kfs[0] - 0.0).abs() < 1e-3);
    assert!((kfs[1] - 1.0).abs() < 1e-3);
    assert!((kfs[2] - 2.0).abs() < 1e-3);

    // Verify Display Matrix rotation (-90 CCW == 90 CW) keeps coded dimensions 320x180 while display is 180x320.
    let rot_sample = std::env::temp_dir().join("simple_video_player_rot90_test.mp4");
    let rot_status = tools
        .command_ffmpeg()
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-display_rotation:v:0",
            "-90",
            "-i",
        ])
        .arg(&gop_sample)
        .args(["-c", "copy"])
        .arg(&rot_sample)
        .status()
        .expect("ffmpeg failed to tag rotated mp4");
    assert!(rot_status.success());

    let rot_info = probe_media(&tools, &rot_sample).expect("probe_media failed on rotated mp4");
    assert_eq!((rot_info.width, rot_info.height), (180, 320));
    assert_eq!((rot_info.coded_width, rot_info.coded_height), (320, 180));
    assert_eq!(rot_info.rotation_quarters, 1);

    // Verify `-noautorotate` outputs exact coded 320x180 yuv420p plane byte length.
    let raw_yuv = tools
        .command_ffmpeg()
        .args(["-hide_banner", "-loglevel", "error", "-noautorotate", "-i"])
        .arg(&rot_sample)
        .args(["-frames:v", "1", "-an", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"])
        .output()
        .expect("ffmpeg -noautorotate decode failed");
    assert!(raw_yuv.status.success());
    assert_eq!(raw_yuv.stdout.len(), 320 * 180 + 2 * 160 * 90);

    let _ = std::fs::remove_file(&rot_sample);
    let _ = std::fs::remove_file(&gop_sample);
}

#[test]
fn test_parse_and_order_hw_candidates_prefers_discrete_gpu_and_filters_vendors() {
    let sample = "\
Hardware acceleration methods:
vdpau
cuda
dxva2
d3d11va
qsv

";
    let parsed = parse_hwaccels(sample);
    assert_eq!(parsed, vec!["vdpau", "cuda", "dxva2", "d3d11va", "qsv"]);

    // All-AMD system (0x1002): CUDA and QSV are skipped completely; dGPU (16 GB) comes first.
    let mut amd_adapters = vec![
        GpuAdapter {
            index: 0,
            vendor_id: 0x1002,
            name: "AMD Radeon(TM) Graphics".into(),
            dedicated_vram_bytes: 512 * 1024 * 1024,
        },
        GpuAdapter {
            index: 1,
            vendor_id: 0x1002,
            name: "AMD Radeon RX 9070 XT".into(),
            dedicated_vram_bytes: 16 * 1024 * 1024 * 1024,
        },
    ];
    sort_gpu_adapters(&mut amd_adapters);
    assert_eq!(amd_adapters[0].index, 1);

    let amd_candidates =
        build_hw_candidates(&parsed, &["cuda", "d3d11va", "dxva2", "qsv"], &amd_adapters);
    assert_eq!(amd_candidates.len(), 4);
    assert_eq!(amd_candidates[0].backend, "d3d11va");
    assert_eq!(amd_candidates[0].device.as_deref(), Some("1"));
    assert_eq!(amd_candidates[0].display_name, "D3D11VA · Radeon RX 9070 XT");
    assert_eq!(amd_candidates[1].backend, "d3d11va");
    assert_eq!(amd_candidates[1].device.as_deref(), Some("0"));
    assert_eq!(amd_candidates[2].backend, "dxva2");
    assert_eq!(amd_candidates[2].device.as_deref(), Some("1"));
    assert_eq!(amd_candidates[3].backend, "dxva2");
    assert_eq!(amd_candidates[3].device.as_deref(), Some("0"));

    // Hybrid NVIDIA (0x10DE) + Intel (0x8086) system: CUDA and QSV are both retained.
    let hybrid_adapters = vec![
        GpuAdapter {
            index: 1,
            vendor_id: PCI_VENDOR_NVIDIA,
            name: "NVIDIA GeForce RTX 4070".into(),
            dedicated_vram_bytes: 12 * 1024 * 1024 * 1024,
        },
        GpuAdapter {
            index: 0,
            vendor_id: PCI_VENDOR_INTEL,
            name: "Intel(R) UHD Graphics".into(),
            dedicated_vram_bytes: 128 * 1024 * 1024,
        },
    ];
    let hybrid_candidates = build_hw_candidates(
        &parsed,
        &["cuda", "d3d11va", "dxva2", "qsv"],
        &hybrid_adapters,
    );
    assert_eq!(hybrid_candidates[0].backend, "cuda");
    assert_eq!(hybrid_candidates.last().map(|c| c.backend.as_str()), Some("qsv"));
}

#[test]
fn test_resolution_badge_landscape_portrait_and_ultrawide_symmetry() {
    let make = |w: u32, h: u32| MediaInfo {
        path: PathBuf::new(),
        file_name: String::new(),
        container: String::new(),
        file_size: 0,
        duration: 0.0,
        bit_rate: None,
        width: w,
        height: h,
        coded_width: w,
        coded_height: h,
        rotation_quarters: 0,
        fps: 30.0,
        video_codec: String::new(),
        video_profile: None,
        pix_fmt: None,
        color_space: None,
        color_range: None,
        video_bitrate: None,
        has_audio: false,
        audio_codec: None,
        sample_rate: None,
        channels: None,
        audio_bitrate: None,
        keyframes: Vec::new(),
    };

    let cases = [
        ((7680, 4320), "8K"),
        ((4320, 7680), "8K"),
        ((7680, 3200), "8K"),
        ((3840, 2160), "4K"),
        ((2160, 3840), "4K"),
        ((3840, 1600), "4K"), // Ultrawide cinema 4K
        ((2560, 1440), "1440p"),
        ((1440, 2560), "1440p"),
        ((1920, 1080), "1080p"),
        ((1080, 1920), "1080p"),
        ((1280, 720), "720p"),
        ((720, 1280), "720p"),
        ((854, 480), "480p"),
        ((480, 854), "480p"),
        ((640, 360), "360p"),
        ((360, 640), "360p"),
    ];

    for ((w, h), expected) in cases {
        assert_eq!(
            make(w, h).resolution_badge(),
            expected,
            "unexpected badge for {w}x{h}"
        );
    }
}

#[test]
fn test_decode_dimensions_preserves_native_odd_coded_and_handles_zero_or_overflow() {
    let mut info = MediaInfo {
        path: PathBuf::new(),
        file_name: String::new(),
        container: String::new(),
        file_size: 0,
        duration: 1.0,
        bit_rate: None,
        width: 480,
        height: 853,
        coded_width: 853,
        coded_height: 480,
        rotation_quarters: 1,
        fps: 30.0,
        video_codec: "H264".into(),
        video_profile: None,
        pix_fmt: None,
        color_space: None,
        color_range: None,
        video_bitrate: None,
        has_audio: false,
        audio_codec: None,
        sample_rate: None,
        channels: None,
        audio_bitrate: None,
        keyframes: Vec::new(),
    };

    // Native odd coded size within GPU limit must NEVER be rounded down, or rawvideo pipe framing breaks!
    assert_eq!(info.decode_dimensions(8192, 8192), (853, 480));

    // When exceeding GPU texture limit, output must be even, >= 2, and <= max.
    let (dw, dh) = info.decode_dimensions(501, 501);
    assert!(dw <= 501 && dh <= 501 && dw >= 2 && dh >= 2);
    assert_eq!(dw % 2, 0);
    assert_eq!(dh % 2, 0);

    // Fallback to width/height when coded dimensions are 0.
    info.coded_width = 0;
    info.coded_height = 0;
    assert_eq!(info.decode_dimensions(8192, 8192), (480, 853));

    // Safe fallback when all dimensions are 0.
    info.width = 0;
    info.height = 0;
    assert_eq!(info.decode_dimensions(8192, 8192), (640, 360));
}

#[test]
fn test_rotation_metadata_precedence_wraparound_and_malformed_inputs() {
    // Display Matrix (`side_data_list`) must take precedence over legacy `tags.rotate`.
    let both: FfprobeStream = serde_json::from_str(
        r#"{"side_data_list":[{"rotation":-90}],"tags":{"rotate":"180"}}"#,
    )
    .unwrap();
    assert_eq!(both.clockwise_rotation_quarters(), 1);

    let cases = [
        (r#"{"side_data_list":[{"rotation":0}]}"#, 0),
        (r#"{"side_data_list":[{"rotation":" -90.0 "}]}"#, 1),
        (r#"{"side_data_list":[{"rotation":-180}]}"#, 2),
        (r#"{"side_data_list":[{"rotation":180}]}"#, 2),
        (r#"{"side_data_list":[{"rotation":-270}]}"#, 3),
        (r#"{"side_data_list":[{"rotation":-450}]}"#, 1),
        (r#"{"side_data_list":[{"rotation":"not_a_number"}]}"#, 0),
        (r#"{"side_data_list":[{}],"tags":{"rotate":"270"}}"#, 3),
        (r#"{"tags":{"rotate":"-90"}}"#, 3),
        (r#"{"tags":{"rotate":"360"}}"#, 0),
        (r#"{"tags":{"rotate":"bad"}}"#, 0),
        (r#"{}"#, 0),
    ];

    for (raw, expected) in cases {
        let stream: FfprobeStream = serde_json::from_str(raw).unwrap();
        assert_eq!(
            stream.clockwise_rotation_quarters(),
            expected,
            "failed on JSON: {raw}"
        );
    }
}

#[test]
fn test_atempo_filter_chain_stays_in_ffmpeg_bounds_and_multiplies_to_target_speed() {
    for &raw_speed in &[
        0.1_f64, 0.25, 0.3, 0.49, 0.5, 0.75, 1.0, 1.5, 2.0, 2.1, 3.3, 4.0, 9.0,
    ] {
        let expected = raw_speed.clamp(0.25, 4.0);
        let chain = build_atempo_filter(raw_speed);
        let mut product = 1.0_f64;
        for part in chain.split(',') {
            let val_str = part
                .strip_prefix("atempo=")
                .expect("each stage must start with atempo=");
            let factor: f64 = val_str.parse().expect("valid float factor");
            assert!(
                (0.5..=2.0).contains(&factor),
                "FFmpeg rejects atempo factor {factor} outside [0.5, 2.0] (chain: {chain})"
            );
            product *= factor;
        }
        assert!(
            (product - expected).abs() < 1e-3,
            "chain {chain} product {product} != expected {expected}"
        );
    }
}

#[test]
fn test_hw_candidates_without_vendor_info_keeps_linux_backends_and_parses_banner() {
    let available = parse_hwaccels(
        "Hardware acceleration methods:\nvaapi\ncuda\nqsv\nvulkan\n",
    );
    // On Linux (empty DXGI adapter list), vendor filtering must NOT drop cuda or qsv.
    let linux_cands =
        build_hw_candidates(&available, &["vaapi", "cuda", "qsv", "vulkan"], &[]);
    let backends: Vec<&str> = linux_cands.iter().map(|c| c.backend.as_str()).collect();
    assert_eq!(backends, vec!["vaapi", "cuda", "qsv", "vulkan"]);
    assert!(linux_cands.iter().all(|c| c.device.is_none()));

    assert_eq!(short_gpu_name("  NVIDIA GeForce RTX 4080 "), "RTX 4080");
    assert_eq!(short_gpu_name("AMD Radeon RX 9070 XT"), "Radeon RX 9070 XT");
    assert_eq!(short_gpu_name("Intel(R) UHD Graphics 770"), "UHD Graphics 770");

    assert_eq!(
        parse_ffmpeg_short_version(
            "ffmpeg version 7.1-full_build-www.gyan.dev Copyright (c) 2000-2024"
        ),
        Some("ffmpeg version 7.1-full_build-www.gyan.dev".into())
    );
    assert_eq!(parse_ffmpeg_short_version("unrelated output"), None);
}

fn mp4_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(payload);
    out
}

fn mp4_box64(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = (16 + payload.len()) as u64;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&1_u32.to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

#[test]
fn test_mp4_moov_parser_handles_64bit_boxes_elst_ctts_and_rejects_corrupt_inputs() {
    let pid = std::process::id();

    // 1. Corrupt / adversarial inputs must never panic, loop infinitely, or allocate >64MB.
    let corrupt_cases: &[(&str, &[u8])] = &[
        ("empty", b""),
        ("truncated_hdr", b"000"),
        // Illegal box size 2 (< 8) must terminate cleanly without infinite loop
        ("bad_small_size", &[0, 0, 0, 2, b'f', b't', b'y', b'p', 0, 0]),
        // Extended 64-bit size marker (1) with truncated 64-bit length
        ("truncated_ext64", &[0, 0, 0, 1, b'm', b'o', b'o', b'v', 0, 0]),
        // Oversized moov (> 64 MB) claiming 128 MB
        (
            "oversized_moov",
            &[0x08, 0x00, 0x00, 0x00, b'm', b'o', b'o', b'v', 0, 0, 0, 0],
        ),
        ("non_mp4_ebml", b"\x1A\x45\xDF\xA3matroska_fake_header_bytes"),
    ];

    for (tag, bytes) in corrupt_cases {
        let p = std::env::temp_dir().join(format!("svp_corrupt_{pid}_{tag}.mp4"));
        std::fs::write(&p, bytes).unwrap();
        assert_eq!(
            probe_mp4_keyframes(&p),
            None,
            "corrupt case {tag} should return None"
        );
        let _ = std::fs::remove_file(&p);
    }

    // 2. Synthetic MP4 with 64-bit extended `mdat`, `mvhd` v1, audio `trak` (ignored),
    //    video `trak` with `elst` v1 (0.5s empty delay + 100-tick media start), `stts`, `ctts` v1, `stss`.
    let mut mvhd_v1 = vec![1_u8, 0, 0, 0]; // version 1 + flags
    mvhd_v1.extend_from_slice(&[0_u8; 16]); // creation + modification (8+8)
    mvhd_v1.extend_from_slice(&1000_u32.to_be_bytes()); // movie_timescale = 1000
    mvhd_v1.extend_from_slice(&[0_u8; 16]);

    let audio_hdlr = {
        let mut h = vec![0_u8; 8];
        h.extend_from_slice(b"soun");
        h.extend_from_slice(&[0_u8; 12]);
        mp4_box(b"hdlr", &h)
    };
    let audio_trak = mp4_box(b"trak", &mp4_box(b"mdia", &audio_hdlr));

    let video_hdlr = {
        let mut h = vec![0_u8; 8];
        h.extend_from_slice(b"vide");
        h.extend_from_slice(&[0_u8; 12]);
        mp4_box(b"hdlr", &h)
    };
    let mut mdhd_v1 = vec![1_u8, 0, 0, 0];
    mdhd_v1.extend_from_slice(&[0_u8; 16]);
    mdhd_v1.extend_from_slice(&1000_u32.to_be_bytes()); // media_timescale = 1000
    mdhd_v1.extend_from_slice(&[0_u8; 8]);

    // elst v1: entry 0 = empty edit 500ms (-1 media_time), entry 1 = media_time 100 ticks
    let mut elst_v1 = vec![1_u8, 0, 0, 0];
    elst_v1.extend_from_slice(&2_u32.to_be_bytes());
    elst_v1.extend_from_slice(&500_u64.to_be_bytes());
    elst_v1.extend_from_slice(&(-1_i64).to_be_bytes());
    elst_v1.extend_from_slice(&[0, 1, 0, 0]);
    elst_v1.extend_from_slice(&2000_u64.to_be_bytes());
    elst_v1.extend_from_slice(&100_i64.to_be_bytes());
    elst_v1.extend_from_slice(&[0, 1, 0, 0]);
    let edts = mp4_box(b"edts", &mp4_box(b"elst", &elst_v1));

    // 4 samples, each 1000 ticks (1.0s) in STTS -> sample 1 DTS=0, sample 3 DTS=2000
    let mut stts_payload = vec![0_u8; 4];
    stts_payload.extend_from_slice(&1_u32.to_be_bytes());
    stts_payload.extend_from_slice(&4_u32.to_be_bytes());
    stts_payload.extend_from_slice(&1000_u32.to_be_bytes());

    // CTTS v1 signed offset: +100 ticks on all 4 samples -> PTS_ticks = DTS + 100 - 100(media_start) = DTS
    // Plus 0.5s empty_delay -> sample 1 PTS = 0.5s, sample 3 PTS = 2.5s
    let mut ctts_payload = vec![1_u8, 0, 0, 0];
    ctts_payload.extend_from_slice(&1_u32.to_be_bytes());
    ctts_payload.extend_from_slice(&4_u32.to_be_bytes());
    ctts_payload.extend_from_slice(&100_i32.to_be_bytes());

    // STSS sync samples: [1, 3]
    let mut stss_payload = vec![0_u8; 4];
    stss_payload.extend_from_slice(&2_u32.to_be_bytes());
    stss_payload.extend_from_slice(&1_u32.to_be_bytes());
    stss_payload.extend_from_slice(&3_u32.to_be_bytes());

    let mut stbl_children = Vec::new();
    stbl_children.extend_from_slice(&mp4_box(b"stts", &stts_payload));
    stbl_children.extend_from_slice(&mp4_box(b"ctts", &ctts_payload));
    stbl_children.extend_from_slice(&mp4_box(b"stss", &stss_payload));
    let minf = mp4_box(b"minf", &mp4_box(b"stbl", &stbl_children));

    let mut mdia_children = Vec::new();
    mdia_children.extend_from_slice(&mp4_box(b"mdhd", &mdhd_v1));
    mdia_children.extend_from_slice(&video_hdlr);
    mdia_children.extend_from_slice(&minf);

    let mut vtrak_children = Vec::new();
    vtrak_children.extend_from_slice(&edts);
    vtrak_children.extend_from_slice(&mp4_box(b"mdia", &mdia_children));
    let video_trak = mp4_box(b"trak", &vtrak_children);

    let mut moov_children = Vec::new();
    moov_children.extend_from_slice(&mp4_box(b"mvhd", &mvhd_v1));
    moov_children.extend_from_slice(&audio_trak);
    moov_children.extend_from_slice(&video_trak);

    let mut file_bytes = Vec::new();
    file_bytes.extend_from_slice(&mp4_box(b"ftyp", b"isom\x00\x00\x02\x00"));
    file_bytes.extend_from_slice(&mp4_box64(b"mdat", &[0_u8; 64]));
    file_bytes.extend_from_slice(&mp4_box64(b"moov", &moov_children));

    let synth_path = std::env::temp_dir().join(format!("svp_synth64_{pid}.mp4"));
    std::fs::write(&synth_path, &file_bytes).unwrap();
    let parsed_kfs = probe_mp4_keyframes(&synth_path).expect("synthetic 64-bit moov should parse");
    let _ = std::fs::remove_file(&synth_path);

    assert_eq!(parsed_kfs.len(), 2);
    assert!((parsed_kfs[0] - 0.5).abs() < 1e-4);
    assert!((parsed_kfs[1] - 2.5).abs() < 1e-4);
}

#[test]
fn test_probe_media_error_paths_and_mov_container_keyframes() {
    let Some(tools) = FfmpegTools::discover() else {
        return;
    };
    let pid = std::process::id();

    // Missing file error path
    let missing = std::env::temp_dir().join(format!("svp_missing_{pid}.mp4"));
    let _ = std::fs::remove_file(&missing);
    assert!(probe_media(&tools, &missing).is_err());

    // Corrupted / non-media file error path
    let garbage = std::env::temp_dir().join(format!("svp_garbage_{pid}.mp4"));
    std::fs::write(&garbage, b"not a valid video container").unwrap();
    assert!(probe_media(&tools, &garbage).is_err());
    let _ = std::fs::remove_file(&garbage);

    // Audio-only file (no video stream) must return clean Err
    let audio_only = std::env::temp_dir().join(format!("svp_audio_only_{pid}.m4a"));
    let st = tools
        .command_ffmpeg()
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=0.4",
            "-c:a",
            "aac",
        ])
        .arg(&audio_only)
        .status()
        .unwrap();
    assert!(st.success());
    let err = probe_media(&tools, &audio_only).unwrap_err();
    assert!(err.contains("No video stream"));
    let _ = std::fs::remove_file(&audio_only);

    // `.mov` container + 180° Display Matrix rotation + silent video: verify keyframes and non-swapped 180° dimensions
    let raw_mov = std::env::temp_dir().join(format!("svp_raw180_{pid}.mov"));
    let mov_path = std::env::temp_dir().join(format!("svp_rot180_{pid}.mov"));
    let raw_st = tools
        .command_ffmpeg()
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=2:size=320x180:rate=20",
            "-c:v",
            "libx264",
            "-g",
            "20",
            "-sc_threshold",
            "0",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&raw_mov)
        .status()
        .unwrap();
    assert!(raw_st.success());

    let mov_st = tools
        .command_ffmpeg()
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-display_rotation:v:0",
            "180",
            "-i",
        ])
        .arg(&raw_mov)
        .args(["-c", "copy"])
        .arg(&mov_path)
        .status()
        .unwrap();
    let _ = std::fs::remove_file(&raw_mov);
    assert!(mov_st.success());

    let mov_info = probe_media(&tools, &mov_path).expect("probe .mov failed");
    let _ = std::fs::remove_file(&mov_path);

    assert!(!mov_info.has_audio);
    assert_eq!(mov_info.rotation_quarters, 2);
    assert_eq!((mov_info.width, mov_info.height), (320, 180));
    assert_eq!((mov_info.coded_width, mov_info.coded_height), (320, 180));
    assert_eq!(mov_info.keyframes.len(), 2);
    assert!((mov_info.keyframes[1] - 1.0).abs() < 0.05);
}
