//! Automatic bus detection.
//!
//! During a learn pass every instance records a coarse band-power envelope of its input,
//! keyed by transport position. An instance is a **bus** when its input is explained, almost
//! exactly, by a non-negative mix of other instances' outputs:
//!
//!   input_X(block, band) ≈ Σ_i w_i · output_i(block, band),   w_i ≥ 0
//!
//! (power adds for unrelated sources; w_i absorbs faders, pan law and sends). Real buses fit
//! almost perfectly. Tracks that merely play *along* with others (an orchestral tutti) fit
//! much worse, because their fine spectro-temporal detail isn't the sum of other tracks.
//!
//! Pass assignment: tracks → 1; a bus → 1 + the deepest bus nested inside it, where bus Z
//! is nested in X if Z's leaf tracks are a proper subset of X's.

use std::collections::BTreeMap;

/// Envelope block length in seconds.
pub const BLOCK_SECONDS: f64 = 0.25;
/// Minimum fit quality (weighted R²) to call something a bus.
pub const R2_MIN: f64 = 0.80;
/// A candidate counts as a child if it explains at least this share of the fit.
pub const CHILD_SHARE_MIN: f64 = 0.02;
/// A bus needs at least this many children (guards against duplicate tracks).
pub const MIN_CHILDREN: usize = 2;
/// Need at least this many common blocks to decide anything.
pub const MIN_BLOCKS: usize = 20;

/// Band-power envelope: block index (transport position / block length) → mean band power.
#[derive(Clone, Debug, Default)]
pub struct Envelope {
    pub n_bands: usize,
    pub blocks: BTreeMap<i64, Vec<f64>>,
}

/// Accumulates analysis frames into blocks.
#[derive(Clone, Debug)]
pub struct EnvelopeBuilder {
    n_bands: usize,
    block_len: f64,
    sums: BTreeMap<i64, (Vec<f64>, u32)>,
}

impl EnvelopeBuilder {
    /// `block_len_samples`: block length in samples (BLOCK_SECONDS × sample rate).
    pub fn new(n_bands: usize, block_len_samples: f64) -> Self {
        Self { n_bands, block_len: block_len_samples, sums: BTreeMap::new() }
    }

    /// Add one frame of band powers whose centre lies at transport sample `pos`.
    pub fn add(&mut self, pos: f64, row: &[f64]) {
        let k = (pos / self.block_len).floor() as i64;
        let e = self.sums.entry(k).or_insert_with(|| (vec![0.0; self.n_bands], 0));
        e.0.iter_mut().zip(row).for_each(|(a, v)| *a += v);
        e.1 += 1;
    }

    pub fn clear(&mut self) {
        self.sums.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.sums.is_empty()
    }

    pub fn finish(&self) -> Envelope {
        let blocks = self
            .sums
            .iter()
            .map(|(k, (s, n))| (*k, s.iter().map(|v| v / *n as f64).collect()))
            .collect();
        Envelope { n_bands: self.n_bands, blocks }
    }
}

/// One instance's data for detection.
pub struct Member {
    /// Input envelope (before the instance's gain).
    pub input: Envelope,
    /// Power factor from input to output during the pass (total gain², linear).
    pub out_power_gain: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    /// Learn pass: 1 for tracks, ≥ 2 for buses.
    pub pass: u8,
    /// Direct children (indices into the member list) if this is a bus.
    pub children: Vec<usize>,
    /// Best fit quality found (weighted R²), for diagnostics.
    pub r2: f64,
}

/// Classify every member. Members with too little data are treated as tracks.
pub fn detect(members: &[Member]) -> Vec<Verdict> {
    let n = members.len();
    let mut verdicts: Vec<Verdict> = (0..n).map(|_| Verdict { pass: 1, children: vec![], r2: 0.0 }).collect();
    for x in 0..n {
        let cands: Vec<usize> = (0..n).filter(|&i| i != x).collect();
        if let Some((r2, w)) = fit(&members[x], &cands.iter().map(|&i| &members[i]).collect::<Vec<_>>()) {
            verdicts[x].r2 = r2;
            let total: f64 = w.iter().map(|(_, share)| share).sum();
            let children: Vec<usize> = w
                .iter()
                .filter(|(_, share)| total > 0.0 && share / total >= CHILD_SHARE_MIN)
                .map(|(j, _)| cands[*j])
                .collect();
            if r2 >= R2_MIN && children.len() >= MIN_CHILDREN {
                verdicts[x].children = children;
            }
        }
    }
    break_cycles(&mut verdicts);
    assign_passes(&mut verdicts);
    verdicts
}

/// Non-negative least squares fit of x's input against candidates' outputs, with each band
/// normalised to equal weight. Returns (R², [(candidate index, contribution)]) or None if
/// there isn't enough overlapping data.
fn fit(x: &Member, cands: &[&Member]) -> Option<(f64, Vec<(usize, f64)>)> {
    let nb = x.input.n_bands;
    let keys: Vec<i64> = x.input.blocks.keys().copied().collect();
    if keys.len() < MIN_BLOCKS || cands.is_empty() {
        return None;
    }
    // Per-band normaliser: mean of the target in that band.
    let mut norm = vec![0.0; nb];
    for k in &keys {
        x.input.blocks[k].iter().zip(norm.iter_mut()).for_each(|(v, n)| *n += v);
    }
    let norm: Vec<f64> = norm.iter().map(|s| (s / keys.len() as f64).max(1e-20)).collect();
    if norm.iter().all(|&v| v <= 1e-19) {
        return None;
    }

    // Rows: (block, band); target b, columns A_j.
    let rows = keys.len() * nb;
    let b: Vec<f64> = keys
        .iter()
        .flat_map(|k| x.input.blocks[k].iter().zip(&norm).map(|(v, n)| v / n).collect::<Vec<_>>())
        .collect();
    let cols: Vec<Vec<f64>> = cands
        .iter()
        .map(|c| {
            let mut col = Vec::with_capacity(rows);
            for k in &keys {
                match c.input.blocks.get(k) {
                    Some(r) => col.extend(r.iter().zip(&norm).map(|(v, n)| v * c.out_power_gain / n)),
                    None => col.extend(std::iter::repeat(0.0).take(nb)),
                }
            }
            col
        })
        .collect();

    // Coordinate-descent NNLS.
    let m = cols.len();
    let mut w = vec![0.0; m];
    let mut r = b.clone(); // residual b - A w
    let sq: Vec<f64> = cols.iter().map(|c| c.iter().map(|v| v * v).sum()).collect();
    for _sweep in 0..300 {
        let mut max_step = 0.0f64;
        for j in 0..m {
            if sq[j] <= 0.0 {
                continue;
            }
            let g: f64 = cols[j].iter().zip(&r).map(|(a, r)| a * r).sum();
            let new = (w[j] + g / sq[j]).max(0.0);
            let d = new - w[j];
            if d != 0.0 {
                cols[j].iter().zip(r.iter_mut()).for_each(|(a, r)| *r -= d * a);
                w[j] = new;
                max_step = max_step.max(d.abs() * sq[j].sqrt());
            }
        }
        if max_step < 1e-9 {
            break;
        }
    }
    let mean_b = b.iter().sum::<f64>() / rows as f64;
    let ss_tot: f64 = b.iter().map(|v| (v - mean_b).powi(2)).sum();
    let ss_res: f64 = r.iter().map(|v| v * v).sum();
    let r2 = if ss_tot > 0.0 { 1.0 - ss_res / ss_tot } else { 0.0 };
    let contrib = w
        .iter()
        .enumerate()
        .filter(|(_, &wj)| wj > 0.0)
        .map(|(j, &wj)| (j, wj * cols[j].iter().sum::<f64>()))
        .collect();
    Some((r2, contrib))
}

/// If X lists Y as a child and Y lists X, keep only the better fit as a bus.
fn break_cycles(v: &mut [Verdict]) {
    let n = v.len();
    for x in 0..n {
        for y in (x + 1)..n {
            if v[x].children.contains(&y) && v[y].children.contains(&x) {
                let loser = if v[x].r2 >= v[y].r2 { y } else { x };
                v[loser].children.clear();
            }
        }
    }
}

fn leaves(v: &[Verdict], x: usize, depth: usize, out: &mut Vec<usize>) {
    if depth > v.len() {
        return; // defensive: longer chains than members means a cycle
    }
    for &c in &v[x].children {
        if v[c].children.is_empty() {
            if !out.contains(&c) {
                out.push(c);
            }
        } else {
            leaves(v, c, depth + 1, out);
        }
    }
}

fn assign_passes(v: &mut [Verdict]) {
    let n = v.len();
    let leaf_sets: Vec<Vec<usize>> = (0..n)
        .map(|x| {
            let mut l = Vec::new();
            leaves(v, x, 0, &mut l);
            l.sort_unstable();
            l
        })
        .collect();
    let is_bus: Vec<bool> = v.iter().map(|x| !x.children.is_empty()).collect();
    // Z below X: Z is a bus whose leaf set is a proper subset of X's.
    let below = |z: usize, x: usize| -> bool {
        z != x
            && is_bus[z]
            && leaf_sets[z].len() < leaf_sets[x].len()
            && leaf_sets[z].iter().all(|l| leaf_sets[x].binary_search(l).is_ok())
    };
    let mut pass = vec![1u8; n];
    // Longest chain by repeated relaxation (n is small).
    for _ in 0..n {
        let mut changed = false;
        for x in 0..n {
            if !is_bus[x] {
                continue;
            }
            let mut p = 2u8;
            for z in 0..n {
                if below(z, x) {
                    p = p.max(pass[z].saturating_add(1));
                }
            }
            if p != pass[x] {
                pass[x] = p;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for (x, p) in pass.into_iter().enumerate() {
        v[x].pass = p;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Analyzer;
    use crate::noise::pink_noise;
    use std::sync::Arc;

    /// Envelope of planar audio, with transport position = sample index + offset.
    fn env(an: &Arc<Analyzer>, x: &[f64], offset: f64) -> Envelope {
        let bf = an.band_powers(&[x]);
        let mut b = EnvelopeBuilder::new(an.n_bands(), BLOCK_SECONDS * an.sr);
        for i in 0..bf.len() {
            b.add(offset + (i * an.hop + an.n_fft / 2) as f64, bf.row(i));
        }
        b.finish()
    }

    /// Synthetic "instrument": noise with its own slowly varying, random level and colour.
    fn source(n: usize, seed: u64, sr: f64) -> Vec<f64> {
        let base = pink_noise(n, seed);
        let mut rng = crate::noise::Rng::new(seed * 7 + 1);
        let seg = (sr * 0.5) as usize;
        let levels: Vec<f64> = (0..n / seg + 2).map(|_| (rng.normal() * 0.8).exp()).collect();
        // One-pole filter with a per-source cutoff for a distinct spectrum.
        let a = 0.2 + 0.7 * ((seed % 5) as f64 / 5.0);
        let mut y = 0.0;
        base.iter()
            .enumerate()
            .map(|(i, v)| {
                y = a * y + (1.0 - a) * v;
                y * levels[i / seg] * 0.1
            })
            .collect()
    }

    #[test]
    fn finds_bus_and_master() {
        let sr = 44100.0;
        let an = Arc::new(Analyzer::new(sr));
        let n = (sr * 30.0) as usize;
        let tracks: Vec<Vec<f64>> = (1..=6).map(|s| source(n, s, sr)).collect();
        // Bus = tracks 0, 1, 2 at different fader gains; master = bus + tracks 3, 4, 5.
        let bus: Vec<f64> = (0..n).map(|i| tracks[0][i] * 0.8 + tracks[1][i] * 1.2 + tracks[2][i] * 0.5).collect();
        let master: Vec<f64> = (0..n).map(|i| bus[i] * 0.9 + tracks[3][i] + tracks[4][i] + tracks[5][i] * 0.7).collect();
        let mut members: Vec<Member> =
            tracks.iter().map(|t| Member { input: env(&an, t, 0.0), out_power_gain: 1.0 }).collect();
        members.push(Member { input: env(&an, &bus, 0.0), out_power_gain: 1.0 });
        members.push(Member { input: env(&an, &master, 0.0), out_power_gain: 1.0 });
        let v = detect(&members);
        let passes: Vec<u8> = v.iter().map(|x| x.pass).collect();
        assert_eq!(passes, vec![1, 1, 1, 1, 1, 1, 2, 3], "{v:#?}");
    }
}
