//! Small numeric helpers, each matching its numpy counterpart in the prototype.

use crate::analysis::BandFrames;

/// Power → dB, floored like the prototype's `db()`.
pub fn db(x: f64) -> f64 {
    10.0 * x.max(1e-20).log10()
}

/// numpy.percentile with the default linear interpolation. Sorts `v` in place.
pub fn percentile(v: &mut [f64], q: f64) -> f64 {
    assert!(!v.is_empty(), "percentile of an empty set");
    v.sort_unstable_by(|a, b| a.total_cmp(b));
    let pos = (q / 100.0).clamp(0.0, 1.0) * (v.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = (lo + 1).min(v.len() - 1);
    v[lo] + (v[hi] - v[lo]) * (pos - lo as f64)
}

/// Moving average over `k` frames per band, with numpy `convolve(..., mode="same")` alignment:
/// out[i] = mean of in[i - k/2 ..= i + (k-1)/2], zeros outside the signal.
pub fn smooth(bf: &BandFrames, k: usize) -> BandFrames {
    if k <= 1 || bf.is_empty() {
        return bf.clone();
    }
    let (n, nb) = (bf.len(), bf.n_bands);
    let mut out = BandFrames { n_bands: nb, data: vec![0.0; n * nb] };
    let (back, fwd) = (k / 2, (k - 1) / 2);
    let mut prefix = vec![0.0; n + 1];
    for b in 0..nb {
        for i in 0..n {
            prefix[i + 1] = prefix[i] + bf.data[i * nb + b];
        }
        for i in 0..n {
            let lo = i.saturating_sub(back);
            let hi = (i + fwd + 1).min(n);
            out.data[i * nb + b] = (prefix[hi] - prefix[lo]) / k as f64;
        }
    }
    out
}

/// Combine one frame's band excesses (dB) into a single value: power-domain p-norm.
/// p = ∞ → loudest band; p = 1 → energy sum.
pub fn combine_bands(e: &[f64], p: f64) -> f64 {
    if p.is_infinite() {
        return e.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    }
    let scale = p * std::f64::consts::LN_10 / 10.0;
    let m = e.iter().map(|v| v * scale).fold(f64::NEG_INFINITY, f64::max);
    let lse = m + e.iter().map(|v| (v * scale - m).exp()).sum::<f64>().ln();
    lse / scale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_matches_numpy() {
        // np.percentile([1, 2, 3, 4], [0, 50, 95, 100]) = [1, 2.5, 3.85, 4]
        let v = [4.0, 1.0, 3.0, 2.0];
        for (q, want) in [(0.0, 1.0), (50.0, 2.5), (95.0, 3.85), (100.0, 4.0)] {
            assert!((percentile(&mut v.clone(), q) - want).abs() < 1e-12);
        }
    }

    #[test]
    fn smooth_matches_numpy_same_mode() {
        let bf = BandFrames { n_bands: 1, data: vec![1.0, 2.0, 3.0, 4.0, 5.0] };
        // np.convolve(c, [.5, .5], "same") = [0.5, 1.5, 2.5, 3.5, 4.5]
        assert_eq!(smooth(&bf, 2).data, vec![0.5, 1.5, 2.5, 3.5, 4.5]);
        // np.convolve(c, [1/3]*3, "same") = [1, 2, 3, 4, 3]
        let s3 = smooth(&bf, 3).data;
        for (a, b) in s3.iter().zip([1.0, 2.0, 3.0, 4.0, 3.0]) {
            assert!((a - b).abs() < 1e-12);
        }
    }

    #[test]
    fn combine_limits() {
        let e = [0.0, 0.0];
        assert_eq!(combine_bands(&e, f64::INFINITY), 0.0);
        assert!((combine_bands(&e, 1.0) - db(2.0)).abs() < 1e-9); // two equal bands: +3.01 dB
        assert!((combine_bands(&e, 2.0) - db(2.0) / 2.0).abs() < 1e-9);
    }
}
