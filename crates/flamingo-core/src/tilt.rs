//! Spectral tilt of a reference track. Mirrors `measure_tilt` in prototype/pinkmix.py.

use crate::analysis::{Analyzer, BandFrames};
use crate::stats::db;

/// Fit range: ignore sub-bass and air, where mixes roll off for other reasons.
pub const TILT_FIT_HZ: (f64, f64) = (50.0, 10000.0);

/// Returns (tilt in dB/oct with pink = −3, rms line-fit error in dB), or None if silent.
/// `noise` are band powers of pink noise from the same analyser.
pub fn measure_tilt(an: &Analyzer, reference: &BandFrames, noise: &BandFrames, gate_db: f64) -> Option<(f64, f64)> {
    let nb = an.n_bands();
    let mean = |bf: &BandFrames, gated: bool| -> Option<Vec<f64>> {
        let mut acc = vec![0.0; nb];
        let mut n = 0usize;
        for i in 0..bf.len() {
            let row = bf.row(i);
            if gated && db(row.iter().sum()) <= gate_db {
                continue;
            }
            acc.iter_mut().zip(row).for_each(|(a, v)| *a += v);
            n += 1;
        }
        (n > 0).then(|| acc.iter().map(|a| db(a / n as f64)).collect())
    };
    let r = mean(reference, true)?;
    let p = mean(noise, false)?;
    let pts: Vec<(f64, f64)> = an
        .fc
        .iter()
        .zip(r.iter().zip(&p))
        .filter(|(fc, _)| **fc >= TILT_FIT_HZ.0 && **fc <= TILT_FIT_HZ.1)
        .map(|(fc, (r, p))| ((fc / 1000.0).log2(), r - p))
        .collect();
    let n = pts.len() as f64;
    let (mx, my) = (pts.iter().map(|p| p.0).sum::<f64>() / n, pts.iter().map(|p| p.1).sum::<f64>() / n);
    let sxy: f64 = pts.iter().map(|(x, y)| (x - mx) * (y - my)).sum();
    let sxx: f64 = pts.iter().map(|(x, _)| (x - mx).powi(2)).sum();
    let slope = sxy / sxx;
    let icept = my - slope * mx;
    let err = (pts.iter().map(|(x, y)| (y - (slope * x + icept)).powi(2)).sum::<f64>() / n).sqrt();
    Some((slope - 3.0, err))
}
