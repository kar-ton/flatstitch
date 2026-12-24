//! The settings shown in every GUI (TZ G-2), stored as flat keys of
//! `config.json` (K-2). Ranges are those of v1.1.0; defaults follow
//! TZ 2.1.

use std::ops::RangeInclusive;

use flatstitch_core::compositor::Interpolation;
use flatstitch_core::features::Detector;
use flatstitch_core::tiff_out::Compression;
use flatstitch_core::{Background, Downscale, StitchOptions};
use serde_json::Value;

use crate::config::Config;

pub const DOWNSCALE_RANGE: RangeInclusive<f64> = 1.0..=16.0;
pub const DOWNSCALE_STEP: f64 = 0.5;
pub const MIN_INLIERS_RANGE: RangeInclusive<usize> = 4..=200;
pub const SHARPEN_RANGE: RangeInclusive<f64> = 1.0..=20.0;
pub const SHARPEN_STEP: f64 = 1.0;
pub const JOBS_RANGE: RangeInclusive<usize> = 1..=64;

pub const DETECTORS: [Detector; 2] = [Detector::Sift, Detector::Orb];
pub const BACKGROUNDS: [Background; 3] = [
    Background::Transparent,
    Background::White,
    Background::Black,
];
pub const COMPRESSIONS: [Compression; 3] = [Compression::Lzw, Compression::Zlib, Compression::None];
pub const INTERPOLATIONS: [Interpolation; 4] = [
    Interpolation::Cubic,
    Interpolation::Linear,
    Interpolation::Lanczos4,
    Interpolation::Nearest,
];

/// Number of logical CPUs, the default for `jobs`.
pub fn cpu_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub detector: Detector,
    pub background: Background,
    pub bundle_adjustment: bool,
    pub auto_orient: bool,
    /// Working resolution chosen per scan (Ш-1); `downscale` is then
    /// kept only for when the user turns it off.
    pub downscale_auto: bool,
    pub downscale: f64,
    pub min_inliers: usize,
    pub sharpen_power: f64,
    pub compression: Compression,
    pub interpolation: Interpolation,
    pub jobs: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            detector: Detector::Sift,
            background: Background::Transparent,
            bundle_adjustment: true,
            auto_orient: true,
            downscale_auto: true,
            downscale: 2.0,
            min_inliers: 12,
            sharpen_power: 6.0,
            compression: Compression::default(),
            interpolation: Interpolation::Cubic,
            jobs: cpu_count().clamp(*JOBS_RANGE.start(), *JOBS_RANGE.end()),
        }
    }
}

fn clamp_f(v: f64, r: &RangeInclusive<f64>) -> f64 {
    if v.is_finite() {
        v.clamp(*r.start(), *r.end())
    } else {
        *r.start()
    }
}

impl Settings {
    /// Settings from `cfg`; missing, invalid or out-of-range values fall
    /// back to defaults or are clamped.
    pub fn from_config(cfg: &Config) -> Settings {
        let d = Settings::default();
        let parse = |k: &str| cfg.str(k).map(str::to_string);
        let num = |k: &str| cfg.values.get(k).and_then(Value::as_f64);
        let uint = |k: &str| {
            cfg.values
                .get(k)
                .and_then(Value::as_u64)
                .map(|v| v as usize)
        };
        let flag = |k: &str| cfg.values.get(k).and_then(Value::as_bool);
        Settings {
            detector: parse("detector")
                .and_then(|s| s.parse().ok())
                .unwrap_or(d.detector),
            background: parse("background")
                .and_then(|s| s.parse().ok())
                .unwrap_or(d.background),
            bundle_adjustment: flag("bundle_adjustment").unwrap_or(d.bundle_adjustment),
            auto_orient: flag("auto_orient").unwrap_or(d.auto_orient),
            // Saved before Ш-1 there was no such key: the old default 1.0
            // becomes auto, a factor the user chose stays.
            downscale_auto: flag("downscale_auto")
                .unwrap_or_else(|| num("downscale").is_none_or(|v| v == 1.0)),
            downscale: num("downscale")
                .map(|v| clamp_f(v, &DOWNSCALE_RANGE))
                .unwrap_or(d.downscale),
            min_inliers: uint("min_inliers")
                .map(|v| v.clamp(*MIN_INLIERS_RANGE.start(), *MIN_INLIERS_RANGE.end()))
                .unwrap_or(d.min_inliers),
            sharpen_power: num("sharpen_power")
                .map(|v| clamp_f(v, &SHARPEN_RANGE))
                .unwrap_or(d.sharpen_power),
            compression: parse("compression")
                .and_then(|s| s.parse().ok())
                .unwrap_or(d.compression),
            interpolation: parse("interpolation")
                .and_then(|s| s.parse().ok())
                .unwrap_or(d.interpolation),
            jobs: uint("jobs")
                .map(|v| v.clamp(*JOBS_RANGE.start(), *JOBS_RANGE.end()))
                .unwrap_or(d.jobs),
        }
    }

    /// Store into `cfg`, leaving its other keys alone.
    pub fn write_to(&self, cfg: &mut Config) {
        cfg.set("detector", self.detector.name());
        cfg.set("background", self.background.name());
        cfg.set("bundle_adjustment", self.bundle_adjustment);
        cfg.set("auto_orient", self.auto_orient);
        cfg.set("downscale_auto", self.downscale_auto);
        cfg.set("downscale", self.downscale);
        cfg.set("min_inliers", self.min_inliers as u64);
        cfg.set("sharpen_power", self.sharpen_power);
        cfg.set("compression", self.compression.name());
        cfg.set("interpolation", self.interpolation.name());
        cfg.set("jobs", self.jobs as u64);
    }

    /// Pipeline options; everything not shown in the GUI keeps the CLI
    /// default, as in v1.1.0.
    pub fn to_options(&self) -> StitchOptions {
        StitchOptions {
            detector: self.detector,
            background: self.background,
            bundle_adjustment: self.bundle_adjustment,
            auto_orient: self.auto_orient,
            downscale: if self.downscale_auto {
                Downscale::Auto
            } else {
                Downscale::Factor(self.downscale)
            },
            min_inliers: self.min_inliers,
            sharpen_power: self.sharpen_power,
            compression: self.compression,
            interpolation: self.interpolation,
            jobs: self.jobs,
            ..StitchOptions::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_sanitising() {
        let mut s = Settings {
            detector: Detector::Orb,
            background: Background::Black,
            downscale_auto: false,
            downscale: 2.5,
            jobs: 3,
            ..Settings::default()
        };
        s.auto_orient = false;
        let mut cfg = Config::default();
        cfg.set("lang", "uk");
        s.write_to(&mut cfg);
        assert_eq!(Settings::from_config(&cfg), s);
        assert_eq!(cfg.lang(), Some("uk"));

        let mut bad = Config::default();
        bad.set("detector", "surf");
        bad.set("downscale", 1000.0);
        bad.set("min_inliers", "many");
        bad.set("jobs", 0);
        let b = Settings::from_config(&bad);
        let d = Settings::default();
        assert_eq!(b.detector, d.detector);
        assert_eq!(b.downscale, 16.0);
        assert_eq!(b.min_inliers, d.min_inliers);
        assert_eq!(b.jobs, 1);
        assert_eq!(
            s.to_options().match_ratio,
            StitchOptions::default().match_ratio
        );
        assert_eq!(s.to_options().downscale, Downscale::Factor(2.5));
        assert_eq!(
            Settings::default().to_options().downscale,
            StitchOptions::default().downscale
        );
    }

    /// Settings saved before Ш-1: the old default 1.0 becomes auto, a
    /// factor the user chose is kept.
    #[test]
    fn old_downscale_setting() {
        let mut cfg = Config::default();
        cfg.set("downscale", 1.0);
        assert!(Settings::from_config(&cfg).downscale_auto);
        cfg.set("downscale", 4.0);
        let s = Settings::from_config(&cfg);
        assert!(!s.downscale_auto);
        assert_eq!(s.to_options().downscale, Downscale::Factor(4.0));
        assert!(Settings::from_config(&Config::default()).downscale_auto);
    }
}
