use super::*;

#[test]
fn test_managed_ffmpeg_bin_dir_and_download_plans_cover_all_supported_platforms() {
    // 1. OS-specific managed bin directory resolution
    let win_dir = managed_ffmpeg_bin_dir_from(
        "windows",
        Some(PathBuf::from("C:/Users/dev/AppData/Local")),
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        win_dir,
        PathBuf::from("C:/Users/dev/AppData/Local")
            .join("simple-video-player")
            .join("bin")
    );

    let mac_dir =
        managed_ffmpeg_bin_dir_from("macos", None, None, Some(PathBuf::from("/Users/dev")))
            .unwrap();
    assert_eq!(
        mac_dir,
        PathBuf::from("/Users/dev/Library/Application Support/simple-video-player/bin")
    );

    let linux_xdg = managed_ffmpeg_bin_dir_from(
        "linux",
        None,
        Some(PathBuf::from("/custom/data")),
        Some(PathBuf::from("/home/dev")),
    )
    .unwrap();
    assert_eq!(
        linux_xdg,
        PathBuf::from("/custom/data/simple-video-player/bin")
    );

    let linux_fallback = managed_ffmpeg_bin_dir_from(
        "linux",
        None,
        Some(PathBuf::new()),
        Some(PathBuf::from("/home/dev")),
    )
    .unwrap();
    assert_eq!(
        linux_fallback,
        PathBuf::from("/home/dev/.local/share/simple-video-player/bin")
    );

    assert_eq!(managed_ffmpeg_bin_dir_from("macos", None, None, None), None);

    // 2. Platform download plans
    match download_plan_for("windows", "x86_64").unwrap() {
        DownloadPlan::SingleArchive { urls } => {
            assert!(
                urls.len() >= 2,
                "Windows should keep primary + fallback archive URLs"
            );
            assert!(urls
                .iter()
                .all(|u| u.starts_with("https://") && u.ends_with(".zip")));
        }
        _ => panic!("expected SingleArchive for windows/x86_64"),
    }

    for (os, arch, expected_segment) in [
        ("macos", "aarch64", "/macos/arm64/"),
        ("macos", "x86_64", "/macos/amd64/"),
        ("linux", "x86_64", "/linux/amd64/"),
        ("linux", "aarch64", "/linux/arm64/"),
    ] {
        match download_plan_for(os, arch).unwrap() {
            DownloadPlan::SeparateArchives {
                ffmpeg_urls,
                ffprobe_urls,
            } => {
                assert!(!ffmpeg_urls.is_empty() && !ffprobe_urls.is_empty());
                assert!(ffmpeg_urls[0].contains(expected_segment));
                assert!(ffprobe_urls[0].contains(expected_segment));
                assert!(ffmpeg_urls[0].ends_with("/ffmpeg.zip"));
                assert!(ffprobe_urls[0].ends_with("/ffprobe.zip"));
            }
            _ => panic!("expected SeparateArchives for {os}/{arch}"),
        }
    }

    assert!(download_plan_for("freebsd", "riscv64").is_err());
}

#[test]
fn test_download_and_install_skips_download_when_ffmpeg_already_exists() {
    let cancel = AtomicBool::new(false);
    let mut statuses = Vec::new();
    let fake_existing = FfmpegTools {
        ffmpeg: PathBuf::from("/mock/bin/ffmpeg"),
        ffprobe: PathBuf::from("/mock/bin/ffprobe"),
        version: Some("ffmpeg version 7.1".to_string()),
        hwaccels: vec!["vaapi".to_string()],
        gpu_adapters: Vec::new(),
    };

    let result = download_and_install_ffmpeg_with(
        &cancel,
        |s| statuses.push(s),
        || Some(fake_existing.clone()),
    )
    .expect("existing FFmpeg should return Ok immediately");

    assert_eq!(result.ffmpeg, PathBuf::from("/mock/bin/ffmpeg"));
    assert_eq!(result.ffprobe, PathBuf::from("/mock/bin/ffprobe"));
    assert!(
        statuses
            .iter()
            .any(|s| s.to_ascii_lowercase().contains("skipping download")),
        "expected status to report skipping download, got: {statuses:?}"
    );
    assert!(
        !statuses
            .iter()
            .any(|s| s.to_ascii_lowercase().contains("downloading")),
        "must not enter download phase when FFmpeg already exists: {statuses:?}"
    );

    // Pre-cancelled flag must abort before even checking discovery.
    let pre_cancelled = AtomicBool::new(true);
    let mut discover_called = false;
    let err = download_and_install_ffmpeg_with(
        &pre_cancelled,
        |_| {},
        || {
            discover_called = true;
            Some(fake_existing.clone())
        },
    )
    .unwrap_err();
    assert!(err.to_ascii_lowercase().contains("cancel"));
    assert!(!discover_called);
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Build a minimal valid uncompressed (STORE) ZIP archive in memory for offline extraction tests.
fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();

    for &(name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(data);
        let size = data.len() as u32;
        let local_offset = out.len() as u32;

        // Local file header
        out.extend_from_slice(&0x0403_4B50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0_u16.to_le_bytes()); // flags
        out.extend_from_slice(&0_u16.to_le_bytes()); // method = STORE
        out.extend_from_slice(&0_u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0_u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x0201_4B50_u32.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20_u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0_u16.to_le_bytes()); // flags
        central.extend_from_slice(&0_u16.to_le_bytes()); // method = STORE
        central.extend_from_slice(&0_u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0_u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0_u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0_u16.to_le_bytes()); // disk number
        central.extend_from_slice(&0_u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0_u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);

    // End of central directory record
    out.extend_from_slice(&0x0605_4B50_u32.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0_u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes()); // comment len
    out
}

#[test]
fn test_offline_zip_extraction_recursive_lookup_and_atomic_binary_install() {
    let pid = std::process::id();
    let root = std::env::temp_dir().join(format!("svp_zip_install_test_{pid}"));
    let _ = std::fs::remove_dir_all(&root);
    let extract_dir = root.join("extract");
    let install_dir = root.join("installed_bin");
    std::fs::create_dir_all(&extract_dir).unwrap();
    let _guard = TempDirGuard(root.clone());

    let ffmpeg_name = binary_file_name("ffmpeg");
    let ffprobe_name = binary_file_name("ffprobe");
    let nested_ffmpeg = format!("ffmpeg-release-build/bin/{ffmpeg_name}");
    let nested_ffprobe = format!("ffmpeg-release-build/bin/{ffprobe_name}");

    let zip_bytes = build_stored_zip(&[
        (&nested_ffmpeg, b"FAKE_FFMPEG_PAYLOAD_V1"),
        (&nested_ffprobe, b"FAKE_FFPROBE_PAYLOAD_V1"),
    ]);
    let zip_path = root.join("sample_bundle.zip");
    std::fs::write(&zip_path, &zip_bytes).unwrap();

    extract_zip_archive(&zip_path, &extract_dir).expect("offline zip extraction should succeed");

    let found_ff = find_file_recursive(&extract_dir, &ffmpeg_name, 4)
        .expect("should locate nested ffmpeg binary");
    let found_fp = find_file_recursive(&extract_dir, &ffprobe_name, 4)
        .expect("should locate nested ffprobe binary");

    let dst_ff = install_dir.join(&ffmpeg_name);
    let dst_fp = install_dir.join(&ffprobe_name);
    install_binary_file(&found_ff, &dst_ff).expect("install ffmpeg");
    install_binary_file(&found_fp, &dst_fp).expect("install ffprobe");

    assert_eq!(std::fs::read(&dst_ff).unwrap(), b"FAKE_FFMPEG_PAYLOAD_V1");
    assert_eq!(std::fs::read(&dst_fp).unwrap(), b"FAKE_FFPROBE_PAYLOAD_V1");

    // Re-installing over an existing binary must overwrite cleanly without leaving `.tmp` files.
    let v2_src = root.join("v2_bin");
    std::fs::write(&v2_src, b"FAKE_FFMPEG_PAYLOAD_V2").unwrap();
    install_binary_file(&v2_src, &dst_ff).expect("overwrite existing ffmpeg");
    assert_eq!(std::fs::read(&dst_ff).unwrap(), b"FAKE_FFMPEG_PAYLOAD_V2");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dst_ff).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "installed Unix binary must be executable");
    }

    // Immediate cancellation must abort before spawning curl.
    let canceled = AtomicBool::new(true);
    let err = download_with_fallback(
        &["https://example.invalid/ffmpeg.zip"],
        &root.join("never.zip"),
        "Test",
        &canceled,
        &mut |_| {},
    )
    .unwrap_err();
    assert!(err.to_ascii_lowercase().contains("cancel"));
}
