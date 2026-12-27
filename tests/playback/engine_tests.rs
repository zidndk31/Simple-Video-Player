use super::clock::*;
use super::decoder::*;
use super::engine::*;
use super::seek::*;
use super::*;
use crate::ffmpeg::FfmpegTools;
use std::io::Read;
use std::process::Stdio;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn test_stderr_indicates_hw_fallback() {
    assert!(stderr_indicates_hw_fallback("Device creation failed: -542398533."));
    assert!(stderr_indicates_hw_fallback(
        "No device available for decoder: device type d3d11va needed for codec h264."
    ));
    assert!(stderr_indicates_hw_fallback(
        "[vist#0:0/h264] Hardware device setup failed for decoder: Generic error"
    ));
    assert!(stderr_indicates_hw_fallback("Auto hwaccel disabled: no device found."));
    assert!(stderr_indicates_hw_fallback("Cannot load nvcuda.dll"));
    assert!(!stderr_indicates_hw_fallback("frame= 120 fps=30 q=-0.0"));
    assert!(!stderr_indicates_hw_fallback("deprecated pixel format used"));
}

#[test]
fn test_build_video_filter_skips_scale_at_native_resolution() {
    assert_eq!(
        build_video_filter(3840, 2160, false, 60.0),
        "format=yuv420p,fps=60.000000"
    );
    assert_eq!(
        build_video_filter(8192, 4608, true, 29.97),
        "scale=8192:4608:flags=bilinear,format=yuv420p,fps=29.970000"
    );
}

#[test]
fn test_frame_buffer_pool_reuses_matching_allocations() {
    let pool: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
    let len = yuv420p_frame_len(320, 180);
    assert_eq!(len, 320 * 180 + 2 * 160 * 90);

    let first = acquire_frame_buffer(&pool, len);
    let first_ptr = first.as_ptr();
    release_frame_buffer(&pool, first);

    let reused = acquire_frame_buffer(&pool, len);
    assert_eq!(reused.as_ptr(), first_ptr);

    // Changing resolution discards stale buffer sizes cleanly.
    release_frame_buffer(&pool, reused);
    let larger_len = yuv420p_frame_len(640, 360);
    let larger = acquire_frame_buffer(&pool, larger_len);
    assert_eq!(larger.len(), larger_len);
}

#[test]
fn test_resolve_seek_target_keyframe_alignment() {
    // 8-second GOP (like x264 default keyint=250 at ~30fps)
    let kfs = vec![0.0, 7.766_667, 15.533_333, 23.3];

    // Forward +5s from 1.0s (raw target 6.0s): strictly advances to 7.766667s instead of rewinding to 0.0s!
    let (pos, fast) = resolve_seek_target(&kfs, 1.0, 6.0, Some(5.0), 30.0);
    assert!(fast);
    assert!((pos - 7.766_667).abs() < 1e-5);

    // Backward -5s from 7.766667s (raw target 2.766667s): snaps back to 0.0s keyframe.
    let (pos, fast) = resolve_seek_target(&kfs, 7.766_667, 2.766_667, Some(-5.0), 30.0);
    assert!(fast);
    assert!((pos - 0.0).abs() < 1e-5);

    // Ultra-wide 30s GOP: falls back to accurate seek when no keyframe is within 4s.
    let sparse = vec![0.0, 30.0];
    let (pos, fast) = resolve_seek_target(&sparse, 1.0, 6.0, Some(5.0), 60.0);
    assert!(!fast);
    assert!((pos - 6.0).abs() < 1e-5);

    // Absolute scrubber click snaps only when close (<= 1.5s), otherwise stays exact.
    let (pos_near, fast_near) = resolve_seek_target(&kfs, 0.0, 8.5, None, 30.0);
    assert!(fast_near);
    assert!((pos_near - 7.766_667).abs() < 1e-5);

    let (pos_mid, fast_mid) = resolve_seek_target(&kfs, 0.0, 4.0, None, 30.0);
    assert!(!fast_mid);
    assert!((pos_mid - 4.0).abs() < 1e-5);
}

#[test]
fn test_yuv420p_frame_len_odd_dimensions_match_ffmpeg_rawvideo_output() {
    // Odd dimensions must use ceiling division `div_ceil(2)` for U and V planes.
    assert_eq!(yuv420p_frame_len(1, 1), 1 + 2);
    assert_eq!(yuv420p_frame_len(853, 480), 853 * 480 + 2 * 427 * 240);
    assert_eq!(yuv420p_frame_len(853, 479), 853 * 479 + 2 * 427 * 240);

    if let Some(tools) = FfmpegTools::discover() {
        let out = tools
            .command_ffmpeg()
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=0.2:size=322x182:rate=10",
                "-vf",
                "crop=321:181:0:0:exact=1,format=yuv420p",
                "-frames:v",
                "1",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "rawvideo",
                "-",
            ])
            .output()
            .expect("ffmpeg odd rawvideo decode failed");
        assert!(out.status.success());
        assert_eq!(out.stdout.len(), yuv420p_frame_len(321, 181));
    }
}

#[test]
fn test_build_video_filter_enforces_format_before_fps_and_no_cpu_rotation() {
    for (w, h, scale, fps) in [(3840, 2160, false, 60.0), (1920, 1080, true, 23.976)] {
        let vf = build_video_filter(w, h, scale, fps);
        let fmt_idx = vf
            .find("format=yuv420p")
            .expect("video filter must convert to yuv420p");
        let fps_idx = vf.find("fps=").expect("video filter must include fps=");
        assert!(
            fmt_idx < fps_idx,
            "`format=yuv420p` MUST precede `fps=` to avoid HW surface pool exhaustion: {vf}"
        );
        assert!(
            !vf.contains("transpose") && !vf.contains("hflip") && !vf.contains("vflip"),
            "rotation must stay on GPU shader, never CPU filter: {vf}"
        );
    }
}

#[test]
fn test_shared_clock_pause_speed_continuity_and_clamping() {
    let mut clock = SharedClock::new(10.0, 1.0);
    assert_eq!(clock.current_pos(), 0.0);
    thread::sleep(Duration::from_millis(15));
    assert_eq!(clock.current_pos(), 0.0, "paused clock must not advance");

    // Clamping to [0.0, duration]
    clock.reset_to(-5.0, false);
    assert_eq!(clock.current_pos(), 0.0);
    clock.reset_to(25.0, false);
    assert_eq!(clock.current_pos(), 10.0);

    // Playing clock advances and preserves continuity across speed changes
    clock.reset_to(2.0, true);
    thread::sleep(Duration::from_millis(25));
    let before_speed_change = clock.current_pos();
    assert!(before_speed_change > 2.01);

    clock.set_speed(3.0);
    let right_after_speed_change = clock.current_pos();
    assert!(
        (right_after_speed_change - before_speed_change).abs() < 0.03,
        "changing speed must not jump timeline position ({before_speed_change} -> {right_after_speed_change})"
    );

    clock.pause();
    let paused_pos = clock.current_pos();
    thread::sleep(Duration::from_millis(20));
    assert!(
        (clock.current_pos() - paused_pos).abs() < 1e-6,
        "clock must freeze immediately after pause()"
    );
}

#[test]
fn test_frame_pool_caps_at_max_pooled_frames_and_drops_mismatched_sizes() {
    let pool: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
    let len_a = yuv420p_frame_len(160, 90);
    for _ in 0..(MAX_POOLED_FRAMES + 3) {
        release_frame_buffer(&pool, vec![0_u8; len_a]);
    }
    assert_eq!(
        pool.lock().unwrap().len(),
        MAX_POOLED_FRAMES,
        "pool must never exceed MAX_POOLED_FRAMES"
    );

    let len_b = yuv420p_frame_len(320, 180);
    let buf_b = acquire_frame_buffer(&pool, len_b);
    assert_eq!(buf_b.len(), len_b);
    assert!(
        pool.lock().unwrap().is_empty(),
        "acquiring a new frame size must purge all stale-sized buffers"
    );
}

#[test]
fn test_read_exact_cancelable_aborts_on_cancel_or_eof() {
    struct ChunkedInfiniteReader {
        cancel_on_second_read: Option<Arc<AtomicBool>>,
        calls: usize,
    }
    impl Read for ChunkedInfiniteReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.calls += 1;
            if self.calls == 2 {
                if let Some(flag) = &self.cancel_on_second_read {
                    flag.store(true, Ordering::Release);
                }
            }
            let n = buf.len().min(4);
            buf[..n].fill(0xAB);
            Ok(n)
        }
    }

    let cancel = Arc::new(AtomicBool::new(false));
    let mut reader = ChunkedInfiniteReader {
        cancel_on_second_read: Some(Arc::clone(&cancel)),
        calls: 0,
    };
    let mut dst = [0_u8; 32];
    assert!(
        read_exact_cancelable(&mut reader, &mut dst, &cancel).is_err(),
        "must abort mid-frame as soon as cancel is signaled"
    );

    // Short EOF must also return Err(())
    let no_cancel = AtomicBool::new(false);
    let mut short_src: &[u8] = &[1, 2, 3];
    let mut buf8 = [0_u8; 8];
    assert!(read_exact_cancelable(&mut short_src, &mut buf8, &no_cancel).is_err());
}

#[test]
fn test_register_child_prevents_orphan_subprocesses_on_cancel_and_replace() {
    let Some(tools) = FfmpegTools::discover() else {
        return;
    };
    let spawn_long_job = || {
        tools
            .command_ffmpeg()
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=30:size=16x16:rate=1",
                "-f",
                "null",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn dummy ffmpeg")
    };

    let slot: ChildSlot = Arc::new(Mutex::new(None));

    // 1. If cancel is ALREADY true when spawn finishes, register_child must kill+reap immediately.
    let already_canceled = AtomicBool::new(true);
    let c1 = spawn_long_job();
    assert!(!register_child(&slot, &already_canceled, c1));
    assert!(slot.lock().unwrap().is_none());

    // 2. Active registration followed by replacement must kill+reap previous child cleanly.
    let active_cancel = AtomicBool::new(false);
    let c2 = spawn_long_job();
    assert!(register_child(&slot, &active_cancel, c2));
    let pid2 = slot.lock().unwrap().as_ref().unwrap().id();

    let c3 = spawn_long_job();
    let pid3 = c3.id();
    assert!(register_child(&slot, &active_cancel, c3));
    assert_ne!(pid2, pid3);
    assert_eq!(slot.lock().unwrap().as_ref().unwrap().id(), pid3);

    reap_child_slot(&slot);
    assert!(slot.lock().unwrap().is_none());
}

#[test]
fn test_player_engine_e2e_coded_frame_seek_coalesce_loop_volume_and_hw_fallback() {
    let Some(tools) = FfmpegTools::discover() else {
        return;
    };
    let pid = std::process::id();
    let sample = std::env::temp_dir().join(format!("svp_engine_e2e_{pid}.mp4"));

    // Create a silent 1.5s 160x90 20fps MP4 tagged with -90 Display Matrix (90° CW portrait).
    // Coded dimensions remain 160x90 while display dimensions are 90x160.
    let tmp_unrot = std::env::temp_dir().join(format!("svp_engine_raw_{pid}.mp4"));
    let st1 = tools
        .command_ffmpeg()
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=1.5:size=160x90:rate=20",
            "-c:v",
            "libx264",
            "-g",
            "10",
            "-sc_threshold",
            "0",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&tmp_unrot)
        .status()
        .unwrap();
    assert!(st1.success());

    let st2 = tools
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
        .arg(&tmp_unrot)
        .args(["-c", "copy"])
        .arg(&sample)
        .status()
        .unwrap();
    let _ = std::fs::remove_file(&tmp_unrot);
    assert!(st2.success());

    let info = crate::ffmpeg::probe_media(&tools, &sample).expect("probe e2e sample");
    assert_eq!((info.width, info.height), (90, 160));
    assert_eq!((info.coded_width, info.coded_height), (160, 90));

    let ctx = egui::Context::default();
    let mut engine = PlayerEngine::new(tools);

    // Default engine invariants (HW Accel must default to false / CPU)
    assert!(!engine.is_hw_accel());
    assert!(!engine.is_looping());
    assert!(!engine.is_muted());
    assert!((engine.speed() - 1.0).abs() < 1e-6);
    assert!((engine.volume() - 0.85).abs() < 1e-4);

    // Volume clamping & auto-unmute invariant
    engine.toggle_mute();
    assert!(engine.is_muted());
    engine.set_volume(1.5);
    assert!(!engine.is_muted(), "raising volume > 0 must auto-unmute");
    assert!((engine.volume() - 1.0).abs() < 1e-6);
    engine.set_volume(-0.2);
    assert_eq!(engine.volume(), 0.0);

    let wait_for_frame = |eng: &PlayerEngine| -> Option<VideoFrame> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if let Some(f) = eng.take_frame() {
                return Some(f);
            }
            thread::sleep(Duration::from_millis(10));
        }
        None
    };

    // Load rotated video: decoded raw frame MUST arrive in unrotated coded dimensions (160x90)
    engine.load(info, ctx.clone());
    assert!(engine.is_playing());
    let first_frame = wait_for_frame(&engine).expect("first decoded YUV420p frame");
    assert_eq!((first_frame.width, first_frame.height), (160, 90));
    assert_eq!(first_frame.data.len(), yuv420p_frame_len(160, 90));
    release_frame_buffer(&engine.frame_pool(), first_frame.data);

    // Rapid consecutive seeks within SEEK_COOLDOWN (85ms) must coalesce into PendingSeek
    engine.seek_relative(0.4, ctx.clone());
    assert!(!engine.has_pending_seek());
    engine.seek_relative(0.4, ctx.clone());
    assert!(
        engine.has_pending_seek(),
        "back-to-back seek within 85ms must coalesce instead of spawning duplicate FFmpeg processes"
    );
    thread::sleep(SEEK_COOLDOWN + Duration::from_millis(15));
    engine.update(ctx.clone());
    assert!(!engine.has_pending_seek(), "pending seek must flush after cooldown");
    let after_seek_frame = wait_for_frame(&engine).expect("frame after coalesced seek");
    assert_eq!((after_seek_frame.width, after_seek_frame.height), (160, 90));

    // Speed clamping & session restart
    engine.set_speed(0.1, ctx.clone());
    assert!((engine.speed() - 0.25).abs() < 1e-6);
    engine.set_speed(9.0, ctx.clone());
    assert!((engine.speed() - 4.0).abs() < 1e-6);
    engine.set_speed(1.0, ctx.clone());

    // Hardware acceleration toggle must either succeed or cleanly fall back to CPU without stalling
    engine.set_hw_accel(true, ctx.clone());
    assert!(engine.is_hw_accel());
    let hw_or_fallback_frame =
        wait_for_frame(&engine).expect("HW accel or automatic CPU fallback frame");
    assert_eq!(
        (hw_or_fallback_frame.width, hw_or_fallback_frame.height),
        (160, 90)
    );
    if engine.hw_backend().is_none() {
        assert!(
            engine.hw_error().is_some(),
            "CPU fallback should record diagnostic HW failure reason"
        );
    }
    let _ = engine.take_hw_status_toast();
    engine.set_hw_accel(false, ctx.clone());

    // End-of-stream behavior: auto-pause when looping=false, then restart from 0 on toggle_play_pause
    let dur = engine.duration();
    if let Ok(mut c) = engine.clock.lock() {
        c.reset_to(dur, true);
    }
    engine.update(ctx.clone());
    assert!(
        !engine.is_playing(),
        "reaching end of video with Loop=Off must auto-pause"
    );
    engine.toggle_play_pause(ctx.clone());
    assert!(
        engine.is_playing() && engine.position() < 0.3,
        "pressing Play at end-of-stream must restart from 0.0s"
    );

    // With Loop=On, reaching end-of-stream must stay playing and wrap back to 0.0s
    engine.set_looping(true);
    thread::sleep(SEEK_COOLDOWN + Duration::from_millis(10));
    if let Ok(mut c) = engine.clock.lock() {
        c.reset_to(dur, true);
    }
    engine.update(ctx.clone());
    assert!(engine.is_playing());
    assert!(engine.position() < 0.3);

    // Unknown-duration (0.0s) container reaching `ended == true` must restart from 0.0s on toggle_play_pause.
    engine.set_looping(false);
    engine.pause();
    if let Ok(mut c) = engine.clock.lock() {
        c.duration = 0.0;
        c.reset_to(0.5, false);
    }
    if let Some(session) = engine.session.as_ref() {
        session.ended.store(true, Ordering::Release);
    }
    thread::sleep(SEEK_COOLDOWN + Duration::from_millis(10));
    engine.toggle_play_pause(ctx.clone());
    assert!(
        engine.is_playing() && engine.position() < 0.25,
        "pressing Play after an ended unknown-duration session must restart from 0.0s"
    );

    // Stop resets to 0.0s and pauses
    engine.stop(ctx);
    assert!(!engine.is_playing());
    assert!(engine.position() < 0.05);

    drop(engine);
    let _ = std::fs::remove_file(&sample);
}
