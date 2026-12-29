//! Run bus detection on WAV files (all at one sample rate). Each file is one "instance input".
//! An optional `+N` after a file shifts its transport position by N samples (latency test).
//!
//!     cargo run --release -p flamingo-core --example detect -- a.wav b.wav bus.wav+256

use flamingo_core::detect::{detect, EnvelopeBuilder, Member, BLOCK_SECONDS};
use flamingo_core::Analyzer;
use std::sync::Arc;

fn read_wav(path: &str) -> (f64, Vec<Vec<f64>>) {
    let mut r = hound::WavReader::open(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let spec = r.spec();
    let nch = spec.channels as usize;
    let s: Vec<f64> = r.samples::<f32>().map(|v| v.unwrap() as f64).collect();
    (spec.sample_rate as f64, (0..nch).map(|c| s.iter().skip(c).step_by(nch).copied().collect()).collect())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut an: Option<Arc<Analyzer>> = None;
    let mut names = Vec::new();
    let mut members = Vec::new();
    for a in &args {
        let (path, off) = match a.rsplit_once('+') {
            Some((p, o)) if o.parse::<f64>().is_ok() => (p, o.parse::<f64>().unwrap()),
            _ => (a.as_str(), 0.0),
        };
        let (sr, ch) = read_wav(path);
        let an = an.get_or_insert_with(|| Arc::new(Analyzer::new(sr))).clone();
        let refs: Vec<&[f64]> = ch.iter().map(|c| c.as_slice()).collect();
        let bf = an.band_powers(&refs);
        let mut b = EnvelopeBuilder::new(an.n_bands(), BLOCK_SECONDS * sr);
        for i in 0..bf.len() {
            b.add(off + (i * an.hop + an.n_fft / 2) as f64, bf.row(i));
        }
        names.push(std::path::Path::new(path).file_stem().unwrap().to_string_lossy().to_string());
        members.push(Member { input: b.finish(), out_power_gain: 1.0 });
    }
    let t = std::time::Instant::now();
    let verdicts = detect(&members);
    eprintln!("detect() took {:.2} s for {} members", t.elapsed().as_secs_f64(), members.len());
    for (i, v) in verdicts.iter().enumerate() {
        let kids: Vec<&str> = v.children.iter().map(|&c| names[c].as_str()).collect();
        println!("{:<32} pass {}  R² {:.3}  {}", names[i], v.pass, v.r2,
                 if kids.is_empty() { String::new() } else { format!("children: {}", kids.join(", ")) });
    }
}
