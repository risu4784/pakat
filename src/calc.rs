use anyhow::{Result, bail};

/// Reserve 5% of net video bitrate for container overhead (moov/interleaving/headers).
pub const CONTAINER_HEADROOM_FACTOR: f64 = 0.95;

/// FFmpeg rates use decimal kilobits; the UI's MB values represent binary MiB.
pub const KILOBITS_PER_MIB: f64 = 1_048_576.0 * 8.0 / 1000.0;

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

impl BitratePlan {
    /// Estimate from the rounded rate passed to FFmpeg, audio and retained duration.
    /// Reuse the conservative container allowance used to allocate the video budget;
    /// encoder rate control and actual muxing overhead can produce a different size.
    pub fn estimated_mb(self) -> f64 {
        let video_with_overhead = f64::from(self.video_kbps_rounded) / CONTAINER_HEADROOM_FACTOR;
        (video_with_overhead + self.audio_kbps) * self.duration_secs / KILOBITS_PER_MIB
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trim {
    pub start_ms: u64,
    pub end_ms: u64,
}

pub fn timestamp(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

fn parse_timestamp(text: &str) -> Option<u64> {
    let (hours, rest) = text.split_once(':')?;
    let (minutes, rest) = rest.split_once(':')?;
    let (seconds, millis) = rest.split_once('.')?;
    if hours.len() < 2
        || minutes.len() != 2
        || seconds.len() != 2
        || millis.len() != 3
        || ![hours, minutes, seconds, millis]
            .iter()
            .all(|s| s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let m = minutes.parse::<u64>().ok()?;
    let s = seconds.parse::<u64>().ok()?;
    if m >= 60 || s >= 60 {
        return None;
    }
    hours
        .parse::<u64>()
        .ok()?
        .checked_mul(3600000)?
        .checked_add(m * 60000 + s * 1000 + millis.parse::<u64>().ok()?)
}

impl Trim {
    pub fn full(duration: f64) -> Self {
        let mut end_ms = (duration * 1000.0).round() as u64;
        if end_ms as f64 / 1000.0 > duration {
            end_ms = end_ms.saturating_sub(1);
        }
        Self {
            start_ms: 0,
            end_ms,
        }
    }

    pub fn parse(start: &str, end: &str, duration: f64) -> Result<Self> {
        let (Some(start_ms), Some(end_ms)) = (parse_timestamp(start), parse_timestamp(end)) else {
            bail!("Use HH:MM:SS.mmm for both times.");
        };
        let trim = Self { start_ms, end_ms };
        trim.validate(duration)?;
        Ok(trim)
    }

    pub fn validate(self, duration: f64) -> Result<()> {
        if self.start_ms >= self.end_ms {
            bail!("Start must be earlier than end.");
        }
        if !duration.is_finite() || self.end_ms as f64 / 1000.0 > duration {
            bail!("End exceeds the source duration.");
        }
        Ok(())
    }

    pub fn seconds(self) -> f64 {
        (self.end_ms - self.start_ms) as f64 / 1000.0
    }

    pub fn source_fraction(self, duration: f64) -> f64 {
        // A full trim can be a fraction of a millisecond shorter than the probed duration.
        if self == Self::full(duration) {
            1.0
        } else {
            self.seconds() / duration
        }
    }
}

/// Calculates required video bitrate in kbps from target file size (MB),
/// duration (seconds), and audio bitrate (kbps).
///
/// Formula:
/// - `total_kbps = (target_mb * 1_048_576 * 8 / 1000) / duration_secs`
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

    let total_kbps = (target_mb * KILOBITS_PER_MIB) / duration_secs;
    let net_kbps = total_kbps - audio_kbps;
    let video_kbps = net_kbps * CONTAINER_HEADROOM_FACTOR;

    if video_kbps < 1.0 {
        bail!(
            "Target is too small for {} with {audio_kbps:.0} kbps audio. Allow at least 1 kbps for video.",
            format_duration(duration_secs)
        );
    }

    if !video_kbps.is_finite() || video_kbps > u32::MAX as f64 {
        bail!("Target size is too large for this duration.");
    }
    let headroom_kbps = net_kbps - video_kbps;
    let video_kbps_rounded = video_kbps.floor() as u32;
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
pub fn estimate_eta_secs(duration_secs: f64, current_secs: f64, speed: Option<f64>) -> Option<f64> {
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

/// Formats a size in the UI's binary MB units, always with two decimals.
pub fn format_mb(mb: f64) -> String {
    format!("{mb:.2} MB")
}

/// Formats byte count as MiB, labelled MB for consistency with the existing UI.
pub fn format_bytes_mb(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    format_mb(mb)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Percentage,
    Size,
}

pub fn parse_target_mb(raw: &str) -> Result<f64> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        bail!("Enter a positive whole number of MB using digits only.");
    }
    let mb = raw
        .parse::<u32>()
        .map_err(|_| anyhow::anyhow!("Size is too large."))?;
    if mb == 0 {
        bail!("Enter at least 1 MB.");
    }
    Ok(f64::from(mb))
}

pub fn percentage_mb(bytes: u64, percent: u8, duration: f64, trim: Trim) -> Result<f64> {
    trim.validate(duration)?;
    if !(1..=99).contains(&percent) || bytes == 0 {
        bail!("Percentage needs a known source size and a value from 1 to 99%.");
    }
    Ok(bytes as f64 / 1_048_576.0 * f64::from(percent) / 100.0 * trim.source_fraction(duration))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_requires_positive_whole_mb_and_encodable_rate() {
        for raw in [
            "",
            " 1",
            "1 ",
            "-1",
            "+1",
            "1.0",
            "1e2",
            "2MB",
            "NaN",
            "0",
            "000",
            "4294967296",
            "18446744073709551616",
        ] {
            assert!(parse_target_mb(raw).is_err(), "{raw}");
        }
        assert_eq!(parse_target_mb("025").unwrap(), 25.0);
        assert!(calculate_bitrate(1.0, KILOBITS_PER_MIB * 2.0, 0.0).is_err());
        assert!(calculate_bitrate(1.0, KILOBITS_PER_MIB / 128.0, 128.0).is_err());
        assert!(calculate_bitrate(u32::MAX as f64, 1.0, 0.0).is_err());
    }

    #[test]
    fn percentage_scales_by_source_bytes_and_selected_time() {
        let bytes = 100 * 1024 * 1024;
        let trim = Trim {
            start_ms: 2500,
            end_ms: 5000,
        };
        assert_eq!(percentage_mb(bytes, 50, 10.0, trim).unwrap(), 12.5);
        for pct in [1, 99] {
            assert_eq!(
                percentage_mb(bytes, pct, 10.0001, Trim::full(10.0001)).unwrap(),
                f64::from(pct)
            );
        }
        for pct in [0, 100] {
            assert!(percentage_mb(bytes, pct, 10.0, trim).is_err());
        }
        assert!(percentage_mb(0, 50, 10.0, trim).is_err());
    }

    #[test]
    fn validates_trim_boundaries_and_format() {
        let end = "00:01:00.001";
        for start in [
            "00:00:60.000",
            "00:60:00.000",
            "0:00:00.000",
            "00:00:00.00",
            "-1:00:00.000",
            "9999999999999999999:00:00.000",
            end,
            "00:01:01.000",
        ] {
            assert!(Trim::parse(start, end, 62.0).is_err());
        }
        assert!(Trim::parse("00:00:00.000", end, 60.0).is_err());
        assert_eq!(
            Trim::parse("00:00:00.001", end, 60.001).unwrap().seconds(),
            60.0
        );
        assert_eq!(timestamp(Trim::full(3661.1239).end_ms), "01:01:01.123");
        assert_eq!(Trim::full(1.001).end_ms, 1001);
    }

    #[test]
    fn calculates_exact_target_bitrate_formula() {
        // 10 MB over 60 s with 128 kbps audio:
        // Binary MiB converted to decimal kilobits, as FFmpeg expects.
        // total = (10 * 1048576 * 8 / 1000) / 60 = 1398.101333...
        // video = (1398.101333... - 128) * 0.95 = 1206.596266...
        let plan = calculate_bitrate(10.0, 60.0, 128.0).expect("valid plan");
        assert!((plan.total_kbps - 1398.101333).abs() < 1e-4);
        assert!((plan.video_kbps - 1206.596266).abs() < 1e-4);
        assert_eq!(plan.video_kbps_rounded, 1206);
        assert!((plan.headroom_kbps - (plan.total_kbps - 128.0) * 0.05).abs() < 1e-4);
        assert!(!plan.is_very_low);
    }

    #[test]
    fn handles_zero_audio_muted() {
        let plan = calculate_bitrate(25.0, 100.0, 0.0).expect("valid plan");
        let expected_total = (25.0 * KILOBITS_PER_MIB) / 100.0;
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
        assert_eq!(format_mb(18.459), "18.46 MB");
        assert_eq!(format_mb(0.001), "0.00 MB");
        assert_eq!(format_mb(50.0), "50.00 MB");
    }

    #[test]
    fn estimates_from_commanded_rates_audio_duration_and_container_allowance() {
        let mut plan = calculate_bitrate(10.0, 60.0, 128.0).unwrap();
        assert!((plan.estimated_mb() - 9.995510704).abs() < 1e-8);
        assert!(plan.estimated_mb() < plan.target_mb);
        // Changing the commanded rate must change the estimate even at the same target.
        plan.video_kbps_rounded = 1000;
        assert!((plan.estimated_mb() - 8.444535105).abs() < 1e-8);
        let full = plan.estimated_mb();
        plan.duration_secs = 30.0;
        assert!((plan.estimated_mb() - full / 2.0).abs() < 1e-10);
        let with_audio = plan.estimated_mb();
        plan.audio_kbps = 0.0;
        // 128000 bits/s * 30s / 8 is 480000 bytes of audio.
        assert!((with_audio - plan.estimated_mb() - 480000.0 / 1048576.0).abs() < 1e-10);
        let video_only = 1000000.0 * 30.0 / 8.0 / 1048576.0;
        assert!(plan.estimated_mb() > video_only);
    }
}
