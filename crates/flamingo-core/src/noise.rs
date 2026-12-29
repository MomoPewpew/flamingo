//! Pink noise generation (the calibration reference).

use realfft::RealFftPlanner;

/// Small deterministic PRNG (xorshift64*) with Box–Muller normals; no external deps.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn uniform(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }
    pub fn normal(&mut self) -> f64 {
        let (u1, u2) = (self.uniform(), self.uniform());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }
}

/// `n` samples of unit-RMS pink noise (power ∝ 1/f), by spectral shaping like the prototype.
pub fn pink_noise(n: usize, seed: u64) -> Vec<f64> {
    let mut planner = RealFftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    let mut rng = Rng::new(seed);
    let mut x: Vec<f64> = (0..n).map(|_| rng.normal()).collect();
    let mut spec = fwd.make_output_vec();
    fwd.process(&mut x, &mut spec).expect("fft sizes");
    for (i, c) in spec.iter_mut().enumerate() {
        *c = if i == 0 { Default::default() } else { *c / (i as f64).sqrt() };
    }
    // Inverse real FFT requires purely real DC (and Nyquist for even n).
    spec[0].im = 0.0;
    if n % 2 == 0 {
        let last = spec.len() - 1;
        spec[last].im = 0.0;
    }
    let mut y = inv.make_output_vec();
    inv.process(&mut spec, &mut y).expect("fft sizes");
    let rms = (y.iter().map(|v| v * v).sum::<f64>() / n as f64).sqrt();
    y.iter_mut().for_each(|v| *v /= rms);
    y
}
