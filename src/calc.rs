use anyhow::{Result, bail};

/// Reserve 5% of net video bitrate for container overhead (moov/interleaving/headers).
pub const CONTAINER_HEADROOM_FACTOR: f64 = 0.95;

/// Below this video bitrate (kbps), quality will typically be very degraded.
pub const LOW_VIDEO_BITRATE_WARN_KBPS: f64 = 100.0;

/// Fallback audio bitrate estimate when using stream copy and ffprobe didn't report one.
pub const DEFAULT_COPY_AUDIO_KBPS: f64 = 128.0;

/// Calculated bitrate breakdown for target-file-size encoding.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BitratePlan {
    pub target_mb: f64,
    pub duration_secs: f64,
    pub total_kbps: f64,
    pub audio_kbps: f64,
    pub video_kbps: f64,
    pub video_kbps_rounded: u32,
    pub headroom_kbps: f64,
    pub is_very_low: bool,
}

/// Calculates required video bitrate in kbps from target file size (MB),
/// duration (seconds), and audio bitrate (kbps).
///
/// Formula:
/// - `total_kbps = (target_mb * 8192.0) / duration_secs`
/// - `video_kbps = (total_kbps - audio_kbps) * 0.95`
pub fn calculate_bitrate(
    target_mb: f64,
    duration_secs: f64,
    audio_kbps: f64,
) -> Result<BitratePlan> {
    if !target_mb.is_finite() || target_mb <= 0.0 {
        bail!("Target file size must be a positive number (MB).");
    }
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        bail!("Video duration must be greater than 0 seconds.");
    }
    if !audio_kbps.is_finite() || audio_kbps < 0.0 {
        bail!("Audio bitrate must be zero or positive.");
    }

    let total_kbps = (target_mb * 8192.0) / duration_secs;
    let net_kbps = total_kbps - audio_kbps;
    let video_kbps = net_kbps * CONTAINER_HEADROOM_FACTOR;

    if video_kbps <= 0.0 {
        let min_audio_mb = (audio_kbps * duration_secs) / 8192.0;
        bail!(
            "Target size ({target_mb:.2} MB) is too small for {duration} with {audio_kbps:.0} kbps audio (audio alone needs ~{min_audio_mb:.2} MB).",
            duration = format_duration(duration_secs)
        );
    }

    let headroom_kbps = net_kbps - video_kbps;
    let video_kbps_rounded = video_kbps.floor().max(1.0) as u32;
    let is_very_low = video_kbps < LOW_VIDEO_BITRATE_WARN_KBPS;

    Ok(BitratePlan {
        target_mb,
        duration_secs,
        total_kbps,
        audio_kbps,
        video_kbps,
        video_kbps_rounded,
        headroom_kbps,
        is_very_low,
    })
}

/// Estimates remaining seconds for the current pass based on encoding speed multiplier.
pub fn estimate_eta_secs(
    duration_secs: f64,
    current_secs: f64,
    speed: Option<f64>,
) -> Option<f64> {
    let speed = speed?;
    if !duration_secs.is_finite() || duration_secs <= 0.0 || !speed.is_finite() || speed <= 0.01 {
        return None;
    }
    let remaining = (duration_secs - current_secs.max(0.0)).max(0.0);
    Some(remaining / speed)
}

/// Combines per-pass progress (0.0..=1.0) into overall job progress (0.0..=1.0).
pub fn compute_overall_progress(pass_index: u8, total_passes: u8, pass_fraction: f32) -> f32 {
    if total_passes == 0 {
        return 0.0;
    }
    let clamped = pass_fraction.clamp(0.0, 1.0);
    let completed = pass_index.saturating_sub(1) as f32;
    ((completed + clamped) / total_passes as f32).clamp(0.0, 1.0)
}

/// Formats seconds as `MM:SS` or `HH:MM:SS`.
pub fn format_duration(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "--:--".to_string();
    }
    let total = secs.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Formats an optional ETA in seconds.
pub fn format_eta(eta_secs: Option<f64>) -> String {
    match eta_secs {
        Some(secs) if secs.is_finite() && secs >= 0.0 => format_duration(secs),
        _ => "--:--".to_string(),
    }
}

/// Formats byte count as MiB (matching the `8192` binary MB convention used in bitrate math).
pub fn format_bytes_mb(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    format!("{mb:.2} MB")
}

/// Checks whether a parsed target size string is a valid positive finite number.
pub fn parse_target_mb(raw: &str) -> Option<f64> {
    let val = raw.trim().parse::<f64>().ok()?;
    if val.is_finite() && val > 0.0 {
        Some(val)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculates_exact_target_bitrate_formula() {
        // 10 MB over 60 s with 128 kbps audio:
        // total = (10 * 8192) / 60 = 1365.3333...
        // video = (1365.3333... - 128) * 0.95 = 1175.4666...
        let plan = calculate_bitrate(10.0, 60.0, 128.0).expect("valid plan");
        assert!((plan.total_kbps - 1365.333333).abs() < 1e-4);
        assert!((plan.video_kbps - 1175.466666).abs() < 1e-4);
        assert_eq!(plan.video_kbps_rounded, 1175);
        assert!((plan.headroom_kbps - (plan.total_kbps - 128.0) * 0.05).abs() < 1e-4);
        assert!(!plan.is_very_low);
    }

    #[test]
    fn handles_zero_audio_muted() {
        let plan = calculate_bitrate(25.0, 100.0, 0.0).expect("valid plan");
        let expected_total = (25.0 * 8192.0) / 100.0;
        let expected_video = expected_total * 0.95;
        assert!((plan.total_kbps - expected_total).abs() < 1e-6);
        assert!((plan.video_kbps - expected_video).abs() < 1e-6);
    }

    #[test]
    fn flags_very_low_video_bitrate() {
        let plan = calculate_bitrate(1.0, 60.0, 96.0).expect("still positive");
        assert!(plan.video_kbps > 0.0);
        assert!(plan.video_kbps < LOW_VIDEO_BITRATE_WARN_KBPS);
        assert!(plan.is_very_low);
    }

    #[test]
    fn rejects_target_smaller_than_audio() {
        let err = calculate_bitrate(1.0, 120.0, 160.0).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("too small"));
    }

    #[test]
    fn rejects_invalid_inputs() {
        assert!(calculate_bitrate(0.0, 60.0, 128.0).is_err());
        assert!(calculate_bitrate(-5.0, 60.0, 128.0).is_err());
        assert!(calculate_bitrate(f64::NAN, 60.0, 128.0).is_err());
        assert!(calculate_bitrate(10.0, 0.0, 128.0).is_err());
        assert!(calculate_bitrate(10.0, -1.0, 128.0).is_err());
        assert!(calculate_bitrate(10.0, f64::INFINITY, 128.0).is_err());
        assert!(calculate_bitrate(10.0, 60.0, -10.0).is_err());
    }

    #[test]
    fn computes_two_pass_overall_progress() {
        assert!((compute_overall_progress(1, 2, 0.0) - 0.0).abs() < 1e-6);
        assert!((compute_overall_progress(1, 2, 0.5) - 0.25).abs() < 1e-6);
        assert!((compute_overall_progress(1, 2, 1.0) - 0.5).abs() < 1e-6);
        assert!((compute_overall_progress(2, 2, 0.0) - 0.5).abs() < 1e-6);
        assert!((compute_overall_progress(2, 2, 0.5) - 0.75).abs() < 1e-6);
        assert!((compute_overall_progress(2, 2, 1.5) - 1.0).abs() < 1e-6);
        assert!((compute_overall_progress(1, 1, 0.42) - 0.42).abs() < 1e-6);
    }

    #[test]
    fn estimates_eta_correctly() {
        assert_eq!(estimate_eta_secs(120.0, 60.0, Some(2.0)), Some(30.0));
        assert_eq!(estimate_eta_secs(120.0, 130.0, Some(2.0)), Some(0.0));
        assert_eq!(estimate_eta_secs(120.0, 60.0, Some(0.0)), None);
        assert_eq!(estimate_eta_secs(120.0, 60.0, None), None);
    }

    #[test]
    fn formats_duration_and_sizes() {
        assert_eq!(format_duration(0.0), "00:00");
        assert_eq!(format_duration(65.2), "01:05");
        assert_eq!(format_duration(3661.0), "01:01:01");
        assert_eq!(format_duration(f64::NAN), "--:--");
        assert_eq!(format_eta(None), "--:--");
        assert_eq!(format_eta(Some(42.0)), "00:42");
        assert_eq!(format_bytes_mb(10 * 1024 * 1024), "10.00 MB");
    }
}
