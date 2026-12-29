use atomic_float::AtomicF32;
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

#[derive(Enum, Debug, PartialEq, Eq, Clone, Copy)]
pub enum LearnPass {
    #[id = "auto"]
    #[name = "Auto (detect buses)"]
    Auto,
    #[id = "off"]
    #[name = "Off (not in Learn all)"]
    Off,
    #[id = "p1"]
    #[name = "Pass 1 (track)"]
    P1,
    #[id = "p2"]
    #[name = "Pass 2 (bus)"]
    P2,
    #[id = "p3"]
    #[name = "Pass 3 (bus of buses)"]
    P3,
}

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

    /// Which Learn all pass this instance learns in. Auto: pass 1, unless bus detection at
    /// the end of pass 1 finds that this instance's input is a mix of other instances.
    #[id = "pass"]
    pub learn_pass: EnumParam<LearnPass>,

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
            editor_state: EguiState::from_size(430, 520),
            learned_db: Arc::new(AtomicF32::new(0.0)),
            limit_hz: Arc::new(AtomicF32::new(0.0)),

            learn: BoolParam::new("Learn", false),
            learn_pass: EnumParam::new("Learn all pass", LearnPass::Auto),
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
