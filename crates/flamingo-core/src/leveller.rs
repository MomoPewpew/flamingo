//! The learned-gain computation. Mirrors `Meter` / `Leveller` in prototype/pinkmix.py
//! (see SPEC.md §4.3).

use crate::analysis::{Analyzer, BandFrames};
use crate::noise::pink_noise;
use crate::stats::{combine_bands, db, percentile, smooth};
use std::sync::Arc;

/// Analysis settings. Defaults are the prototype's defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Target slope in dB/oct on the per-Hz spectrum (pink = −3, white = 0).
    pub tilt: f64,
    /// Time percentile of the excess (100 = max).
    pub percentile: f64,
    /// Band combination exponent: ∞ = loudest band, 1 = energy sum.
    pub band_sum: f64,
    /// Main (loudness) smoothing window, seconds.
    pub smooth_s: f64,
    /// Transient smoothing window, seconds; 0 disables it.
    pub short_smooth_s: f64,
    /// Where to sit relative to the curve (dB).
    pub offset: f64,
    /// Pink reference level, dBFS RMS.
    pub ref_db: f64,
    /// Frames below this full-band level are ignored (dBFS).
    pub gate_db: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tilt: -3.0,
            percentile: 95.0,
            band_sum: 2.0,
            smooth_s: 0.3,
            short_smooth_s: 0.05,
            offset: 0.0,
            ref_db: -18.0,
            gate_db: -60.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Long,
    Short,
}

impl Window {
    pub fn name(self) -> &'static str {
        match self {
            Window::Long => "long",
            Window::Short => "short",
        }
    }
}

/// Result of learning one source.
#[derive(Clone, Debug)]
pub struct Learned {
    pub gain_db: f64,
    /// Band with the highest percentile excess (informational).
    pub limit_band_hz: f64,
    /// Which smoothing window decided the gain.
    pub set_by: Window,
    pub long_db: f64,
    pub short_db: Option<f64>,
    /// Fraction of frames above the gate (long window), 0–1.
    pub active: f64,
}

struct Measure {
    excess: f64,
    band_hz: f64,
    active: f64,
}

/// One smoothing time scale, calibrated against real pink noise.
struct Meter {
    k: usize,
    target: Vec<f64>,
    cal: f64,
}

impl Meter {
    fn new(an: &Analyzer, noise: &BandFrames, smooth_s: f64, cfg: &Config) -> Self {
        let k = an.frames_for(smooth_s);
        let nb = an.n_bands();
        let sm = smooth(noise, k);
        let ndb: Vec<f64> = sm.data.iter().map(|&v| db(v)).collect();
        let n = sm.len();
        // Per-band target: the noise's own percentile level, plus tilt.
        let mut col = vec![0.0; n];
        let pink_t: Vec<f64> = (0..nb)
            .map(|b| {
                for i in 0..n {
                    col[i] = ndb[i * nb + b];
                }
                percentile(&mut col, cfg.percentile)
            })
            .collect();
        let target = pink_t
            .iter()
            .zip(&an.fc)
            .map(|(t, fc)| t + (cfg.tilt + 3.0) * (fc / 1000.0).log2())
            .collect();
        // Scalar calibration: the noise's combined statistic (so pink at ref → 0 dB).
        let mut e = vec![0.0; nb];
        let mut comb: Vec<f64> = (0..n)
            .map(|i| {
                for b in 0..nb {
                    e[b] = ndb[i * nb + b] - pink_t[b];
                }
                combine_bands(&e, cfg.band_sum)
            })
            .collect();
        let cal = percentile(&mut comb, cfg.percentile);
        Self { k, target, cal }
    }

    fn measure(&self, an: &Analyzer, raw: &BandFrames, cfg: &Config) -> Option<Measure> {
        let nb = an.n_bands();
        let sm = smooth(raw, self.k);
        let mut comb = Vec::with_capacity(sm.len());
        let mut per_band: Vec<Vec<f64>> = vec![Vec::with_capacity(sm.len()); nb];
        let mut e = vec![0.0; nb];
        for i in 0..sm.len() {
            let row = sm.row(i);
            if db(row.iter().sum()) <= cfg.gate_db {
                continue;
            }
            for b in 0..nb {
                e[b] = db(row[b]) - self.target[b];
                per_band[b].push(e[b]);
            }
            comb.push(combine_bands(&e, cfg.band_sum));
        }
        if comb.is_empty() {
            return None;
        }
        let active = comb.len() as f64 / sm.len() as f64;
        let excess = percentile(&mut comb, cfg.percentile) - self.cal;
        let mut best = (f64::NEG_INFINITY, 0);
        for (b, v) in per_band.iter_mut().enumerate() {
            let p = percentile(v, cfg.percentile);
            if p > best.0 {
                best = (p, b);
            }
        }
        Some(Measure { excess, band_hz: an.fc[best.1], active })
    }
}

/// Holds the analyser and the pink-noise calibration for one sample rate.
/// Construction is the expensive part (30 s of noise); `learn` is cheap.
pub struct Leveller {
    pub analyzer: Arc<Analyzer>,
    /// Band powers of unit-RMS pink noise.
    noise: BandFrames,
}

impl Leveller {
    pub fn new(sr: f64) -> Self {
        let analyzer = Arc::new(Analyzer::new(sr));
        let pn = pink_noise((30.0 * sr) as usize, 1234);
        let noise = analyzer.band_powers(&[&pn]);
        Self { analyzer, noise }
    }

    /// Unit-RMS pink-noise band powers (for reference-tilt measurement).
    pub fn noise_frames(&self) -> &BandFrames {
        &self.noise
    }

    /// Compute the learned gain from a source's raw band-power frames.
    /// Returns `None` if the source is silent (all frames below the gate).
    pub fn learn(&self, raw: &BandFrames, cfg: &Config) -> Option<Learned> {
        let an = &self.analyzer;
        let noise = self.noise.scaled(10f64.powf(cfg.ref_db / 10.0));
        let long = Meter::new(an, &noise, cfg.smooth_s, cfg).measure(an, raw, cfg)?;
        let short = (cfg.short_smooth_s > 0.0)
            .then(|| Meter::new(an, &noise, cfg.short_smooth_s, cfg).measure(an, raw, cfg))
            .flatten();
        // The stricter (larger excess → lower gain) time scale wins.
        let (m, set_by) = match &short {
            Some(s) if s.excess > long.excess => (s, Window::Short),
            _ => (&long, Window::Long),
        };
        Some(Learned {
            gain_db: cfg.offset - m.excess,
            limit_band_hz: m.band_hz,
            set_by,
            long_db: cfg.offset - long.excess,
            short_db: short.as_ref().map(|s| cfg.offset - s.excess),
            active: long.active,
        })
    }
}
