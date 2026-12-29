//! STFT → 1/3-octave band powers. Mirrors `Analyzer` in prototype/pinkmix.py.

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use std::sync::Arc;

const F_LO: f64 = 31.5;
const F_HI: f64 = 16000.0;

/// Band powers for a sequence of analysis frames, stored row-major (frame × band).
#[derive(Clone, Debug, Default)]
pub struct BandFrames {
    pub n_bands: usize,
    pub data: Vec<f64>,
}

impl BandFrames {
    pub fn new(n_bands: usize) -> Self {
        Self { n_bands, data: Vec::new() }
    }
    pub fn len(&self) -> usize {
        if self.n_bands == 0 { 0 } else { self.data.len() / self.n_bands }
    }
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
    pub fn row(&self, i: usize) -> &[f64] {
        &self.data[i * self.n_bands..(i + 1) * self.n_bands]
    }
    pub fn push(&mut self, row: &[f64]) {
        debug_assert_eq!(row.len(), self.n_bands);
        self.data.extend_from_slice(row);
    }
    pub fn clear(&mut self) {
        self.data.clear();
    }
    /// Multiply every power by `factor` (a level change of 10·log10(factor) dB).
    pub fn scaled(&self, factor: f64) -> Self {
        Self { n_bands: self.n_bands, data: self.data.iter().map(|v| v * factor).collect() }
    }
}

/// Fixed analysis settings for one sample rate.
pub struct Analyzer {
    pub sr: f64,
    pub n_fft: usize,
    pub hop: usize,
    /// Band centre frequencies (Hz).
    pub fc: Vec<f64>,
    window: Vec<f64>,
    win_norm: f64,
    /// FFT bin range `[start, end)` for each band.
    bands: Vec<(usize, usize)>,
    fft: Arc<dyn RealToComplex<f64>>,
}

impl Analyzer {
    pub fn new(sr: f64) -> Self {
        // Scale FFT size with sample rate so the frequency resolution stays similar.
        let scale = ((sr / 48000.0).round() as usize).max(1);
        let n_fft = 8192 * scale;
        let hop = 2048 * scale;

        // numpy.hanning: symmetric Hann window.
        let window: Vec<f64> = (0..n_fft)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (n_fft - 1) as f64).cos())
            .collect();
        let win_norm = window.iter().map(|w| w * w).sum();

        let bin_hz = sr / n_fft as f64;
        let first_bin_at_or_above = |f: f64| -> usize {
            let mut i = (f / bin_hz).floor().max(0.0) as usize;
            while (i as f64) * bin_hz < f {
                i += 1;
            }
            i
        };
        let mut fc = Vec::new();
        let mut bands = Vec::new();
        for k in -20..15 {
            let c = 1000.0 * 2f64.powf(k as f64 / 3.0);
            if c < F_LO * 0.99 || c > F_HI * 1.01 {
                continue;
            }
            let (lo, hi) = (c * 2f64.powf(-1.0 / 6.0), c * 2f64.powf(1.0 / 6.0));
            if hi >= sr / 2.0 {
                continue;
            }
            let (start, end) = (first_bin_at_or_above(lo), first_bin_at_or_above(hi));
            if end > start {
                fc.push(c);
                bands.push((start, end));
            }
        }

        let fft = RealFftPlanner::<f64>::new().plan_fft_forward(n_fft);
        Self { sr, n_fft, hop, fc, window, win_norm, bands, fft }
    }

    pub fn n_bands(&self) -> usize {
        self.fc.len()
    }

    /// Number of analysis frames that span `seconds` (at least 1). Matches Python's `frames_for`.
    pub fn frames_for(&self, seconds: f64) -> usize {
        ((seconds * self.sr / self.hop as f64).round() as usize).max(1)
    }

    /// Seconds of audio represented by `frames` analysis frames.
    pub fn frames_to_seconds(&self, frames: usize) -> f64 {
        frames as f64 * self.hop as f64 / self.sr
    }

    /// Add one channel's band powers for the frame `samples` (length n_fft) into `out`.
    fn accumulate_frame(&self, samples: &[f64], scratch: &mut Scratch, out: &mut [f64]) {
        for ((d, s), w) in scratch.input.iter_mut().zip(samples).zip(&self.window) {
            *d = s * w;
        }
        self.fft
            .process(&mut scratch.input, &mut scratch.spectrum)
            .expect("FFT buffer sizes are fixed at construction");
        for (o, &(start, end)) in out.iter_mut().zip(&self.bands) {
            // One-sided spectrum: ×2 (bands never contain DC or Nyquist).
            let p: f64 = scratch.spectrum[start..end].iter().map(|c| c.norm_sqr()).sum();
            *o += 2.0 * p / self.win_norm;
        }
    }

    /// Offline analysis of planar audio (one slice per channel, equal lengths).
    pub fn band_powers(self: &Arc<Self>, channels: &[&[f64]]) -> BandFrames {
        let mut stream = BandStream::new(self.clone(), channels.len());
        let mut out = BandFrames::new(self.n_bands());
        let len = channels.first().map_or(0, |c| c.len());
        if len < self.n_fft {
            // Python pads short signals to one frame.
            let padded: Vec<Vec<f64>> = channels
                .iter()
                .map(|c| {
                    let mut v = c.to_vec();
                    v.resize(self.n_fft, 0.0);
                    v
                })
                .collect();
            let refs: Vec<&[f64]> = padded.iter().map(|v| v.as_slice()).collect();
            stream.push_planar(&refs, &mut out);
        } else {
            stream.push_planar(channels, &mut out);
        }
        out
    }
}

struct Scratch {
    input: Vec<f64>,
    spectrum: Vec<Complex<f64>>,
}

/// Incremental analyser: feed audio in blocks, get band-power frames out.
/// Frames start at sample 0 and advance by `hop`, exactly like the offline STFT.
pub struct BandStream {
    an: Arc<Analyzer>,
    pending: Vec<Vec<f64>>,
    scratch: Scratch,
    row: Vec<f64>,
}

impl BandStream {
    pub fn new(an: Arc<Analyzer>, channels: usize) -> Self {
        let scratch = Scratch { input: an.fft.make_input_vec(), spectrum: an.fft.make_output_vec() };
        let row = vec![0.0; an.n_bands()];
        let pending = (0..channels.max(1)).map(|_| Vec::with_capacity(an.n_fft * 2)).collect();
        Self { an, pending, scratch, row }
    }

    pub fn channels(&self) -> usize {
        self.pending.len()
    }

    /// Forget buffered audio (start a fresh frame grid).
    pub fn reset(&mut self) {
        for p in &mut self.pending {
            p.clear();
        }
    }

    /// Feed interleaved samples (`channels()` per frame). Completed frames go to `out`.
    pub fn push_interleaved(&mut self, data: &[f32], out: &mut BandFrames) {
        let nch = self.pending.len();
        for frame in data.chunks_exact(nch) {
            for (p, &s) in self.pending.iter_mut().zip(frame) {
                p.push(s as f64);
            }
        }
        self.drain(out);
    }

    /// Feed planar samples (one slice per channel, equal lengths).
    pub fn push_planar(&mut self, channels: &[&[f64]], out: &mut BandFrames) {
        for (p, c) in self.pending.iter_mut().zip(channels) {
            p.extend_from_slice(c);
        }
        self.drain(out);
    }

    fn drain(&mut self, out: &mut BandFrames) {
        let (n, hop) = (self.an.n_fft, self.an.hop);
        let nch = self.pending.len() as f64;
        while self.pending[0].len() >= n {
            self.row.iter_mut().for_each(|v| *v = 0.0);
            for p in &self.pending {
                self.an.accumulate_frame(&p[..n], &mut self.scratch, &mut self.row);
            }
            self.row.iter_mut().for_each(|v| *v /= nch); // average power over channels
            out.push(&self.row);
            for p in &mut self.pending {
                p.drain(..hop);
            }
        }
    }
}
