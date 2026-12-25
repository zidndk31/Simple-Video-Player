use super::*;

#[test]
fn test_format_helpers() {
    assert_eq!(format_time(0.0), "00:00");
    assert_eq!(format_time(75.4), "01:15");
    assert_eq!(format_time(3661.0), "1:01:01");
    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(2048), "2 KB");
    assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
    assert_eq!(format_bitrate(256_000), "256 kbps");
    assert_eq!(format_bitrate(4_500_000), "4.50 Mbps");
}
