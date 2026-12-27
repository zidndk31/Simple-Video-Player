//! Frameless window edge resizing and Windows DWM-safe monitor maximize/fullscreen helpers.

use eframe::egui;

#[cfg(windows)]
#[derive(Clone, Copy, Debug)]
pub struct WinSavedFloatingRect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// Handle 6px outer-edge 8-way frameless window resizing when floating.
pub fn handle_window_resize_edges(ctx: &egui::Context) {
    let border = 6.0_f32;
    let (hover_pos, primary_pressed, rect) = ctx.input(|i| {
        (
            i.pointer.hover_pos(),
            i.pointer.button_pressed(egui::PointerButton::Primary),
            i.screen_rect(),
        )
    });
    let Some(pos) = hover_pos else {
        return;
    };

    let near_left = pos.x - rect.left() < border;
    let near_right = rect.right() - pos.x < border;
    let near_top = pos.y - rect.top() < border;
    let near_bottom = rect.bottom() - pos.y < border;

    let (dir, cursor) = match (near_left, near_right, near_top, near_bottom) {
        (true, _, true, _) => (
            Some(egui::ResizeDirection::NorthWest),
            Some(egui::CursorIcon::ResizeNorthWest),
        ),
        (_, true, true, _) => (
            Some(egui::ResizeDirection::NorthEast),
            Some(egui::CursorIcon::ResizeNorthEast),
        ),
        (true, _, _, true) => (
            Some(egui::ResizeDirection::SouthWest),
            Some(egui::CursorIcon::ResizeSouthWest),
        ),
        (_, true, _, true) => (
            Some(egui::ResizeDirection::SouthEast),
            Some(egui::CursorIcon::ResizeSouthEast),
        ),
        (true, _, _, _) => (
            Some(egui::ResizeDirection::West),
            Some(egui::CursorIcon::ResizeHorizontal),
        ),
        (_, true, _, _) => (
            Some(egui::ResizeDirection::East),
            Some(egui::CursorIcon::ResizeHorizontal),
        ),
        (_, _, true, _) => (
            Some(egui::ResizeDirection::North),
            Some(egui::CursorIcon::ResizeVertical),
        ),
        (_, _, _, true) => (
            Some(egui::ResizeDirection::South),
            Some(egui::CursorIcon::ResizeVertical),
        ),
        _ => (None, None),
    };

    if let Some(cursor_icon) = cursor {
        ctx.set_cursor_icon(cursor_icon);
    }
    if primary_pressed {
        if let Some(direction) = dir {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
        }
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RawPixelRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// Choose a 1-pixel overscan edge on `target` that does not cross into any adjacent monitor in `others`.
/// Making a borderless OpenGL window 1px larger than `rcMonitor`/`rcWork` keeps it on Windows 11 DWM's
/// composed desktop path instead of promoting it to DirectFlip / independent MPO hardware scanout,
/// which otherwise corrupts OpenGL framebuffers on rotated portrait monitors driven by an iGPU (CASO).
#[cfg(any(windows, test))]
fn compute_dwm_safe_overscan_rect(
    target: RawPixelRect,
    full_monitor: RawPixelRect,
    others: &[RawPixelRect],
) -> (i32, i32, i32, i32) {
    let base_w = (target.right - target.left).max(1);
    let base_h = (target.bottom - target.top).max(1);

    let overlaps_any = |cand: RawPixelRect| -> bool {
        others.iter().any(|m| {
            cand.left < m.right
                && cand.right > m.left
                && cand.top < m.bottom
                && cand.bottom > m.top
        })
    };

    // Prefer extending off the outer edge of `full_monitor` (never across an internal taskbar edge
    // and never bleeding 1px onto a neighbor monitor).
    let candidates = [
        // 1. Extend bottom edge by +1px if target touches the monitor's bottom edge
        (
            target.bottom == full_monitor.bottom,
            RawPixelRect {
                bottom: target.bottom + 1,
                ..target
            },
        ),
        // 2. Extend top edge by -1px if target touches the monitor's top edge
        (
            target.top == full_monitor.top,
            RawPixelRect {
                top: target.top - 1,
                ..target
            },
        ),
        // 3. Extend right edge by +1px if target touches the monitor's right edge
        (
            target.right == full_monitor.right,
            RawPixelRect {
                right: target.right + 1,
                ..target
            },
        ),
        // 4. Extend left edge by -1px if target touches the monitor's left edge
        (
            target.left == full_monitor.left,
            RawPixelRect {
                left: target.left - 1,
                ..target
            },
        ),
    ];

    for (touches_outer_edge, cand) in candidates {
        if touches_outer_edge && !overlaps_any(cand) {
            return (
                cand.left,
                cand.top,
                (cand.right - cand.left).max(1),
                (cand.bottom - cand.top).max(1),
            );
        }
    }

    // Fallback if surrounded on all 4 sides: extend bottom by +1px.
    (target.left, target.top, base_w, base_h + 1)
}

#[cfg(windows)]
pub fn extract_win32_hwnd(_cc: &eframe::CreationContext<'_>) -> isize {
    win32_find_process_window()
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct Win32Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct Win32Point {
    x: i32,
    y: i32,
}

#[cfg(windows)]
#[repr(C)]
struct Win32MonitorInfo {
    cb_size: u32,
    rc_monitor: Win32Rect,
    rc_work: Win32Rect,
    dw_flags: u32,
}

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn GetActiveWindow() -> isize;
    fn IsWindowVisible(hwnd: isize) -> i32;
    fn GetWindowThreadProcessId(hwnd: isize, lpdw_process_id: *mut u32) -> u32;
    fn EnumWindows(
        lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32,
        l_param: isize,
    ) -> i32;
    fn GetClassNameW(hwnd: isize, lp_class_name: *mut u16, n_max_count: i32) -> i32;
    fn GetWindowRect(hwnd: isize, lp_rect: *mut Win32Rect) -> i32;
    fn GetCursorPos(lp_point: *mut Win32Point) -> i32;
    fn SetWindowPos(
        hwnd: isize,
        hwnd_insert_after: isize,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        u_flags: u32,
    ) -> i32;
    fn MonitorFromWindow(hwnd: isize, dw_flags: u32) -> isize;
    fn GetMonitorInfoW(hmonitor: isize, lpmi: *mut Win32MonitorInfo) -> i32;
    fn EnumDisplayMonitors(
        hdc: isize,
        lprc_clip: *const Win32Rect,
        lpfn_enum: unsafe extern "system" fn(isize, isize, *mut Win32Rect, isize) -> i32,
        dw_data: isize,
    ) -> i32;
}

#[cfg(windows)]
pub fn win32_find_process_window() -> isize {
    struct SearchCtx {
        pid: u32,
        found: isize,
    }

    unsafe extern "system" fn enum_proc(hwnd: isize, lparam: isize) -> i32 {
        let ctx = unsafe { &mut *(lparam as *mut SearchCtx) };
        let mut win_pid = 0_u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut win_pid);
        }
        if win_pid != ctx.pid || unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        let mut buf = [0_u16; 64];
        let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len > 0 {
            let class_name = String::from_utf16_lossy(&buf[..len as usize]);
            if class_name == "Window Class" {
                ctx.found = hwnd;
                return 0;
            }
        }
        1
    }

    let pid = std::process::id();
    let active = unsafe { GetActiveWindow() };
    if active != 0 && unsafe { IsWindowVisible(active) } != 0 {
        let mut active_pid = 0_u32;
        unsafe {
            GetWindowThreadProcessId(active, &mut active_pid);
        }
        if active_pid == pid {
            return active;
        }
    }

    let mut search = SearchCtx { pid, found: 0 };
    unsafe {
        EnumWindows(enum_proc, &mut search as *mut SearchCtx as isize);
    }
    search.found
}

#[cfg(windows)]
pub fn win32_get_window_rect(hwnd: isize) -> Option<WinSavedFloatingRect> {
    if hwnd == 0 {
        return None;
    }
    let mut r = Win32Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let ok = unsafe { GetWindowRect(hwnd, &mut r) };
    if ok == 0 {
        return None;
    }
    let w = r.right - r.left;
    let h = r.bottom - r.top;
    if w <= 0 || h <= 0 {
        return None;
    }
    Some(WinSavedFloatingRect {
        left: r.left,
        top: r.top,
        width: w,
        height: h,
    })
}

#[cfg(windows)]
pub fn win32_monitor_bounds(hwnd: isize, fullscreen: bool) -> Option<WinSavedFloatingRect> {
    const MONITOR_DEFAULTTONEAREST: u32 = 0x0000_0002;
    if hwnd == 0 {
        return None;
    }

    unsafe extern "system" fn collect_monitors(
        hmon: isize,
        _hdc: isize,
        _rc: *mut Win32Rect,
        data: isize,
    ) -> i32 {
        let list = unsafe { &mut *(data as *mut Vec<(isize, RawPixelRect)>) };
        let mut info = Win32MonitorInfo {
            cb_size: std::mem::size_of::<Win32MonitorInfo>() as u32,
            rc_monitor: Win32Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            rc_work: Win32Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            dw_flags: 0,
        };
        if unsafe { GetMonitorInfoW(hmon, &mut info) } != 0 {
            list.push((
                hmon,
                RawPixelRect {
                    left: info.rc_monitor.left,
                    top: info.rc_monitor.top,
                    right: info.rc_monitor.right,
                    bottom: info.rc_monitor.bottom,
                },
            ));
        }
        1
    }

    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if hmon == 0 {
        return None;
    }

    let mut info = Win32MonitorInfo {
        cb_size: std::mem::size_of::<Win32MonitorInfo>() as u32,
        rc_monitor: Win32Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        rc_work: Win32Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        dw_flags: 0,
    };
    if unsafe { GetMonitorInfoW(hmon, &mut info) } == 0 {
        return None;
    }

    let full_mon = RawPixelRect {
        left: info.rc_monitor.left,
        top: info.rc_monitor.top,
        right: info.rc_monitor.right,
        bottom: info.rc_monitor.bottom,
    };
    let target = if fullscreen {
        full_mon
    } else {
        RawPixelRect {
            left: info.rc_work.left,
            top: info.rc_work.top,
            right: info.rc_work.right,
            bottom: info.rc_work.bottom,
        }
    };

    let mut all_monitors: Vec<(isize, RawPixelRect)> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            0,
            std::ptr::null(),
            collect_monitors,
            &mut all_monitors as *mut Vec<(isize, RawPixelRect)> as isize,
        );
    }
    let others: Vec<RawPixelRect> = all_monitors
        .into_iter()
        .filter(|(h, _)| *h != hmon)
        .map(|(_, r)| r)
        .collect();

    let (left, top, width, height) = compute_dwm_safe_overscan_rect(target, full_mon, &others);
    Some(WinSavedFloatingRect {
        left,
        top,
        width,
        height,
    })
}

#[cfg(windows)]
pub fn win32_apply_window_rect(hwnd: isize, rect: WinSavedFloatingRect, activate_top: bool) {
    const HWND_TOP: isize = 0;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_FRAMECHANGED: u32 = 0x0020;

    if hwnd == 0 {
        return;
    }
    let flags = if activate_top {
        SWP_FRAMECHANGED
    } else {
        SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED
    };
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOP,
            rect.left,
            rect.top,
            rect.width,
            rect.height,
            flags,
        );
    }
}

#[cfg(windows)]
pub fn win32_restore_rect_for_drag(hwnd: isize, saved: WinSavedFloatingRect) {
    const MONITOR_DEFAULTTONEAREST: u32 = 0x0000_0002;
    let mut pt = Win32Point {
        x: saved.left + saved.width / 2,
        y: saved.top + 20,
    };
    let _ = unsafe { GetCursorPos(&mut pt) };

    let (left, top) = {
        let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut info = Win32MonitorInfo {
            cb_size: std::mem::size_of::<Win32MonitorInfo>() as u32,
            rc_monitor: Win32Rect { left: 0, top: 0, right: 0, bottom: 0 },
            rc_work: Win32Rect { left: 0, top: 0, right: 0, bottom: 0 },
            dw_flags: 0,
        };
        if hmon != 0 && unsafe { GetMonitorInfoW(hmon, &mut info) } != 0 {
            let work = info.rc_work;
            let mon_w = (work.right - work.left).max(1) as f32;
            let ratio = ((pt.x - work.left) as f32 / mon_w).clamp(0.15_f32, 0.85_f32);
            let x = pt.x - (saved.width as f32 * ratio).round() as i32;
            let max_x = (work.right - saved.width).max(work.left);
            (x.clamp(work.left, max_x), (pt.y - 18).max(work.top))
        } else {
            (pt.x - saved.width / 2, pt.y - 18)
        }
    };

    let restored = WinSavedFloatingRect {
        left,
        top,
        width: saved.width,
        height: saved.height,
    };
    win32_apply_window_rect(hwnd, restored, false);
}

#[cfg(test)]
#[path = "../../tests/platform/window_tests.rs"]
mod tests;
