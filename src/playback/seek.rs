use std::time::Duration;

pub(super) const SEEK_COOLDOWN: Duration = Duration::from_millis(85);
const MAX_RELATIVE_KEYFRAME_SNAP_SECS: f64 = 4.0;
const MAX_ABSOLUTE_KEYFRAME_SNAP_SECS: f64 = 1.5;

/// Snap a seek target to a nearby video keyframe (if available) so FFmpeg can jump directly to an
/// I-frame with `-noaccurate_seek` while keeping audio and the UI clock 100% synchronized.
pub(super) fn resolve_seek_target(
    keyframes: &[f64],
    current_pos: f64,
    target_secs: f64,
    direction_hint: Option<f64>,
    duration: f64,
) -> (f64, bool) {
    if keyframes.is_empty() {
        return (target_secs, false);
    }
    if target_secs <= 0.05 {
        return (0.0, true);
    }
    let max_valid = if duration > 0.0 {
        (duration - 0.05).max(0.0)
    } else {
        f64::INFINITY
    };

    match direction_hint {
        Some(delta) if delta > 0.0 => {
            // Forward relative seek (`→` / `>>`): pick the closest keyframe strictly ahead of `current_pos`.
            let min_forward = current_pos + 0.20;
            let best = keyframes
                .iter()
                .copied()
                .filter(|&kf| kf > min_forward && kf <= max_valid)
                .min_by(|a, b| {
                    (a - target_secs)
                        .abs()
                        .partial_cmp(&(b - target_secs).abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            if let Some(kf) = best {
                if (kf - target_secs).abs() <= MAX_RELATIVE_KEYFRAME_SNAP_SECS {
                    return (kf, true);
                }
            }
            (target_secs, false)
        }
        Some(delta) if delta < 0.0 => {
            // Backward relative seek (`←` / `<<`): pick the closest keyframe strictly behind `current_pos`.
            let max_backward = (current_pos - 0.20).max(0.0);
            let best = keyframes
                .iter()
                .copied()
                .filter(|&kf| kf <= max_backward)
                .min_by(|a, b| {
                    (a - target_secs)
                        .abs()
                        .partial_cmp(&(b - target_secs).abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            if let Some(kf) = best {
                if (kf - target_secs).abs() <= MAX_RELATIVE_KEYFRAME_SNAP_SECS {
                    return (kf, true);
                }
            }
            (target_secs, false)
        }
        _ => {
            // Timeline click/scrub: snap only when a keyframe is close to the clicked timestamp.
            let best = keyframes
                .iter()
                .copied()
                .filter(|&kf| kf <= max_valid)
                .min_by(|a, b| {
                    (a - target_secs)
                        .abs()
                        .partial_cmp(&(b - target_secs).abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            if let Some(kf) = best {
                if (kf - target_secs).abs() <= MAX_ABSOLUTE_KEYFRAME_SNAP_SECS {
                    return (kf, true);
                }
            }
            (target_secs, false)
        }
    }
}
