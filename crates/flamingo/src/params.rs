use atomic_float::AtomicF32;
use std::sync::atomic::{AtomicU8, Ordering};
use nih_plug::prelude::*;
use nih_plug_egui::EguiState;
use flamingo_core::Config;
use std::sync::Arc;

#[derive(Enum, Debug, PartialEq, Eq, Clone, Copy)]
pub enum Role {
    #[id = "none"]
    #[name = "None"]
    None,
    #[id = "lead"]
    #[name = "Lead (+3 dB)"]
    Lead,
    #[id = "support"]
    #[name = "Support (-3 dB)"]
    Support,
    #[id = "texture"]
    #[name = "Texture (-8 dB)"]
    Texture,
}

impl Role {
    pub fn offset_db(self) -> f32 {
        match self {
            Role::None => 0.0,
            Role::Lead => 3.0,
            Role::Support => -3.0,
            Role::Texture => -8.0,
        }
    }
}

#[derive(Enum, Debug, PartialEq, Eq, Clone, Copy)]
pub enum BandSum {
    #[id = "max"]
    #[name = "Loudest band"]
    LoudestBand,
    #[id = "p4"]
    #[name = "p = 4"]
    P4,
    #[id = "p2"]
    #[name = "p = 2 (default)"]
    P2,
    #[id = "sum"]
    #[name = "Energy sum"]
    EnergySum,
}

impl BandSum {
    pub fn exponent(self) -> f64 {
        match self {
            BandSum::LoudestBand => f64::INFINITY,
            BandSum::P4 => 4.0,
            BandSum::P2 => 2.0,
            BandSum::EnergySum => 1.0,
        }
    }
}

/// Learn all pass setting (stored in `PinkParams::learn_pass`): 0 = not in Learn all,
/// 1..=MAX_PASS = that pass, AUTO_PASS = detect once, then store the detected pass.
pub const OFF_PASS: u8 = 0;
pub const MAX_PASS: u8 = 12;
pub const AUTO_PASS: u8 = 255;

#[derive(Params)]
pub struct PinkParams {
    #[persist = "editor-state"]
    pub editor_state: Arc<EguiState>,

    /// The learned gain (dB). Owned by the analysis worker, saved with the project.
    #[persist = "learned-db"]
    pub learned_db: Arc<AtomicF32>,
    /// Band that set the learned gain (Hz), for display after reloading a project.
    #[persist = "limit-hz"]
    pub limit_hz: Arc<AtomicF32>,

    /// While on, the source is recorded; switching it off computes and applies the gain.
    #[id = "learn"]
    pub learn: BoolParam,

    /// Which Learn all pass this instance learns in (see OFF_PASS / AUTO_PASS). Not a host
    /// parameter: Auto detection rewrites it, which plugins may not do to host parameters.
    #[persist = "learn-pass"]
    pub learn_pass: Arc<AtomicU8>,

    #[id = "makeup"]
    pub makeup: FloatParam,

    #[id = "role"]
    pub role: EnumParam<Role>,

    #[id = "tilt"]
    pub tilt: FloatParam,

    #[id = "pctl"]
    pub percentile: FloatParam,

    #[id = "bandsum"]
    pub band_sum: EnumParam<BandSum>,

    #[id = "bypass"]
    pub bypass: BoolParam,
}

impl Default for PinkParams {
    fn default() -> Self {
        Self {
            editor_state: EguiState::from_size(430, 600),
            learned_db: Arc::new(AtomicF32::new(0.0)),
            limit_hz: Arc::new(AtomicF32::new(0.0)),

            learn: BoolParam::new("Learn", false),
            learn_pass: Arc::new(AtomicU8::new(1)),
            makeup: FloatParam::new("Makeup", 0.0, FloatRange::Linear { min: -24.0, max: 24.0 })
                .with_smoother(SmoothingStyle::Linear(50.0))
                .with_step_size(0.1)
                .with_unit(" dB"),
            role: EnumParam::new("Role", Role::None),
            tilt: FloatParam::new("Tilt", -3.0, FloatRange::Linear { min: -9.0, max: 3.0 })
                .with_step_size(0.1)
                .with_unit(" dB/oct"),
            percentile: FloatParam::new("Percentile", 95.0, FloatRange::Linear { min: 80.0, max: 100.0 })
                .with_step_size(0.5)
                .with_unit(" %"),
            band_sum: EnumParam::new("Band sum", BandSum::P2),
            bypass: BoolParam::new("Bypass", false).make_bypass(),
        }
    }
}

impl PinkParams {
    pub fn pass_setting(&self) -> u8 {
        self.learn_pass.load(Ordering::SeqCst)
    }

    pub fn set_pass_setting(&self, v: u8) {
        self.learn_pass.store(v, Ordering::SeqCst);
    }

    /// Analysis settings from the current parameter values.
    pub fn config(&self) -> Config {
        Config {
            tilt: self.tilt.value() as f64,
            percentile: self.percentile.value() as f64,
            band_sum: self.band_sum.value().exponent(),
            ..Config::default()
        }
    }
}
