//! Analysis core of Flamingo.
//!
//! A port of the Python prototype (`prototype/pinkmix.py`), which stays the reference
//! implementation: `tools/compare_with_prototype.py` checks that both agree.
//!
//! Typical use: feed a source's audio through [`BandStream`] (or [`Analyzer::band_powers`]
//! offline) to collect raw band-power frames, then call [`Leveller::learn`] with a [`Config`].
//! Because the raw frames are kept, changing the config later only needs another `learn`.

pub mod analysis;
pub mod detect;
pub mod leveller;
pub mod noise;
pub mod stats;
pub mod tilt;

pub use analysis::{Analyzer, BandFrames, BandStream};
pub use leveller::{Config, Learned, Leveller, Window};
pub use tilt::measure_tilt;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::noise::pink_noise;

    fn db_to_amp(db: f64) -> f64 {
        10f64.powf(db / 20.0)
    }

    #[test]
    fn pink_at_reference_level_is_about_zero() {
        let sr = 44100.0;
        let lev = Leveller::new(sr);
        let x: Vec<f64> = pink_noise(10 * sr as usize, 99).iter().map(|v| v * db_to_amp(-18.0)).collect();
        let raw = lev.analyzer.band_powers(&[&x]);
        let g = lev.learn(&raw, &Config::default()).unwrap().gain_db;
        assert!(g.abs() < 1.0, "pink at ref should land near 0 dB, got {g}");
    }

    #[test]
    fn level_change_is_compensated_exactly() {
        let sr = 48000.0;
        let lev = Leveller::new(sr);
        let tone: Vec<f64> = (0..5 * sr as usize)
            .map(|i| 0.1 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / sr).sin())
            .collect();
        let louder: Vec<f64> = tone.iter().map(|v| v * db_to_amp(6.0)).collect();
        let cfg = Config::default();
        let a = lev.learn(&lev.analyzer.band_powers(&[&tone]), &cfg).unwrap().gain_db;
        let b = lev.learn(&lev.analyzer.band_powers(&[&louder]), &cfg).unwrap().gain_db;
        assert!((a - b - 6.0).abs() < 0.01, "{a} vs {b}");
    }

    #[test]
    fn silence_is_none() {
        let lev = Leveller::new(44100.0);
        let x = vec![0.0; 44100 * 2];
        assert!(lev.learn(&lev.analyzer.band_powers(&[&x]), &Config::default()).is_none());
    }

    #[test]
    fn streaming_equals_offline() {
        let an = std::sync::Arc::new(Analyzer::new(44100.0));
        let x = pink_noise(44100 * 3, 5);
        let offline = an.band_powers(&[&x, &x]);
        let mut stream = BandStream::new(an.clone(), 2);
        let mut out = BandFrames::new(an.n_bands());
        let inter: Vec<f32> = x.iter().flat_map(|&v| [v as f32, v as f32]).collect();
        for block in inter.chunks(2 * 333) {
            stream.push_interleaved(block, &mut out);
        }
        assert_eq!(out.len(), offline.len());
        for (a, b) in out.data.iter().zip(&offline.data) {
            assert!((a - b).abs() <= 1e-6 * b.abs().max(1e-12), "{a} vs {b}");
        }
    }

    #[test]
    fn tilt_of_pink_is_minus_three() {
        let lev = Leveller::new(44100.0);
        let x = pink_noise(44100 * 20, 77);
        let raw = lev.analyzer.band_powers(&[&x]);
        let (t, err) = measure_tilt(&lev.analyzer, &raw, lev.noise_frames(), -60.0).unwrap();
        assert!((t + 3.0).abs() < 0.1 && err < 1.0, "tilt {t}, err {err}");
    }
}
