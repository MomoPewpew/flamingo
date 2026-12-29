//! Learn gains for WAV files with default settings; prints one tab-separated line per file:
//! name, gain_db, limit_band_hz, set_by, long_db, short_db, active_pct.
//! All files must share one sample rate. Used by tools/compare_with_prototype.py.
//!
//!     cargo run --release -p flamingo-core --example learn -- a.wav b.wav

use flamingo_core::{Config, Leveller};

fn read_wav(path: &str) -> (f64, Vec<Vec<f64>>) {
    let mut r = hound::WavReader::open(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let spec = r.spec();
    let nch = spec.channels as usize;
    let samples: Vec<f64> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.unwrap() as f64).collect(),
        hound::SampleFormat::Int => {
            let scale = (1u64 << (spec.bits_per_sample - 1)) as f64;
            r.samples::<i32>().map(|s| s.unwrap() as f64 / scale).collect()
        }
    };
    let chans = (0..nch).map(|c| samples.iter().skip(c).step_by(nch).copied().collect()).collect();
    (spec.sample_rate as f64, chans)
}

fn main() {
    let files: Vec<String> = std::env::args().skip(1).collect();
    if files.is_empty() {
        eprintln!("usage: learn FILE.wav...");
        std::process::exit(2);
    }
    let cfg = Config::default();
    let mut lev: Option<Leveller> = None;
    for f in &files {
        let (sr, chans) = read_wav(f);
        let lev = lev.get_or_insert_with(|| Leveller::new(sr));
        assert_eq!(lev.analyzer.sr, sr, "{f}: all files must share one sample rate");
        let refs: Vec<&[f64]> = chans.iter().map(|c| c.as_slice()).collect();
        let raw = lev.analyzer.band_powers(&refs);
        let name = std::path::Path::new(f).file_name().unwrap().to_string_lossy();
        match lev.learn(&raw, &cfg) {
            None => println!("{name}\tsilent"),
            Some(l) => println!(
                "{name}\t{:.3}\t{:.1}\t{}\t{:.3}\t{}\t{:.1}",
                l.gain_db,
                l.limit_band_hz,
                l.set_by.name(),
                l.long_db,
                l.short_db.map_or("-".into(), |v| format!("{v:.3}")),
                100.0 * l.active
            ),
        }
    }
}
