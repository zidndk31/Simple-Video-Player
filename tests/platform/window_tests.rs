use super::*;

#[test]
fn test_dwm_safe_overscan_avoids_neighbor_monitor_and_taskbar() {
    // Primary landscape monitor on left (0,0..2560,1440), portrait iGPU monitor on right (2560,-240..3640,1680)
    let primary = RawPixelRect {
        left: 0,
        top: 0,
        right: 2560,
        bottom: 1440,
    };
    let portrait_full = RawPixelRect {
        left: 2560,
        top: -240,
        right: 3640,
        bottom: 1680,
    };
    // Bottom taskbar takes 48px (rcWork.bottom = 1632 != full.bottom = 1680)
    let portrait_work = RawPixelRect {
        left: 2560,
        top: -240,
        right: 3640,
        bottom: 1632,
    };

    // Maximized on portrait monitor: bottom touches taskbar (not outer edge), left touches primary monitor,
    // so overscan chooses top outer edge (-241) without overlapping primary monitor or taskbar!
    let (mx, my, mw, mh) =
        compute_dwm_safe_overscan_rect(portrait_work, portrait_full, &[primary]);
    assert_eq!((mx, my, mw, mh), (2560, -241, 1080, 1873));

    // Fullscreen on portrait monitor: bottom outer edge is free, so overscan extends bottom by +1px (1921px tall)
    // and never bleeds onto the left primary monitor!
    let (fx, fy, fw, fh) =
        compute_dwm_safe_overscan_rect(portrait_full, portrait_full, &[primary]);
    assert_eq!((fx, fy, fw, fh), (2560, -240, 1080, 1921));
}

#[test]
fn test_dwm_safe_overscan_all_multi_monitor_and_taskbar_topologies() {
    // Left secondary monitor (-1080,0..0,1920) with top taskbar (rcWork.top = 40),
    // primary on right (0,0..2560,1440), and lower monitor below (-1080,1920..0,3000):
    // top is taskbar, right is primary, bottom is lower monitor -> MUST pick left outer edge (-1081).
    let left_full = RawPixelRect {
        left: -1080,
        top: 0,
        right: 0,
        bottom: 1920,
    };
    let left_work_top_taskbar = RawPixelRect {
        left: -1080,
        top: 40,
        right: 0,
        bottom: 1920,
    };
    let right_primary = RawPixelRect {
        left: 0,
        top: 0,
        right: 2560,
        bottom: 1440,
    };
    let below_mon = RawPixelRect {
        left: -1080,
        top: 1920,
        right: 0,
        bottom: 3000,
    };

    let (x, y, w, h) = compute_dwm_safe_overscan_rect(
        left_work_top_taskbar,
        left_full,
        &[right_primary, below_mon],
    );
    assert_eq!((x, y, w, h), (-1081, 40, 1081, 1880));

    // Right edge selection when top=taskbar, bottom=neighbor, left=neighbor, right=free
    let center_full = RawPixelRect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    let center_work = RawPixelRect {
        left: 0,
        top: 48,
        right: 1920,
        bottom: 1080,
    };
    let bottom_neighbor = RawPixelRect {
        left: 0,
        top: 1080,
        right: 1920,
        bottom: 2160,
    };
    let (rx, ry, rw, rh) =
        compute_dwm_safe_overscan_rect(center_work, center_full, &[bottom_neighbor]);
    assert_eq!((rx, ry, rw, rh), (0, 48, 1921, 1032));

    // Fallback when completely surrounded on all 4 sides still returns positive valid dimensions
    let surrounded_neighbors = [
        RawPixelRect {
            left: 0,
            top: 1080,
            right: 1920,
            bottom: 2160,
        },
        RawPixelRect {
            left: 0,
            top: -1080,
            right: 1920,
            bottom: 0,
        },
        RawPixelRect {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
        },
        RawPixelRect {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        },
    ];
    let (sx, sy, sw, sh) =
        compute_dwm_safe_overscan_rect(center_full, center_full, &surrounded_neighbors);
    assert_eq!((sx, sy, sw, sh), (0, 0, 1920, 1081));
}
