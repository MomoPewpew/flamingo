//! Flamingo plugin (milestone 2: a single node, no hub yet). See SPEC.md.
//!
//! Signal flow: in ──► [analysis tap] ──► × (learned + role) ──► × makeup ──► out
//! The tap only runs while Learn is on, and only copies samples into a ring buffer; the
//! analysis itself runs on a background thread (worker.rs).

use nih_plug::prelude::*;
use std::sync::atomic::Ordering;
use std::sync::Arc;

mod editor;
mod group;
mod params;
mod worker;

use params::PinkParams;
use worker::{Shared, Worker};

/// Ring buffer length: seconds of audio the worker may fall behind before samples are dropped.
const RING_SECONDS: f32 = 2.0;
/// Ramp time for learned-gain and role changes.
const GAIN_RAMP_MS: f32 = 50.0;

pub struct PinkMix {
    params: Arc<PinkParams>,
    shared: Arc<Shared>,
    producer: Option<rtrb::Producer<f32>>,
    worker: Option<Worker>,
    channels: usize,
    sample_rate: f32,
    /// Smooths learned gain + role offset (dB).
    static_gain: Smoother<f32>,
    static_target: f32,
}

impl Default for PinkMix {
    fn default() -> Self {
        let params = Arc::new(PinkParams::default());
        group::register(&params);
        Self {
            params,
            shared: Arc::new(Shared::default()),
            producer: None,
            worker: None,
            channels: 2,
            sample_rate: 48000.0,
            static_gain: Smoother::new(SmoothingStyle::Linear(GAIN_RAMP_MS)),
            static_target: f32::NAN,
        }
    }
}

impl Plugin for PinkMix {
    const NAME: &'static str = "Flamingo";
    const VENDOR: &'static str = "Flamingo";
    const URL: &'static str = "https://github.com/MomoPewpew/flamingo";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(2),
            main_output_channels: NonZeroU32::new(2),
            ..AudioIOLayout::const_default()
        },
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(1),
            main_output_channels: NonZeroU32::new(1),
            ..AudioIOLayout::const_default()
        },
    ];

    const SAMPLE_ACCURATE_AUTOMATION: bool = false;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        editor::create(self.params.clone(), self.shared.clone())
    }

    fn initialize(
        &mut self,
        layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        _context: &mut impl InitContext<Self>,
    ) -> bool {
        self.channels = layout.main_input_channels.map_or(2, |c| c.get() as usize);
        self.sample_rate = buffer_config.sample_rate;

        // (Re)start the worker for this sample rate / channel count. Dropping the old one joins it.
        self.worker = None;
        let cap = (RING_SECONDS * self.sample_rate) as usize * self.channels;
        let (producer, consumer) = rtrb::RingBuffer::new(cap);
        self.producer = Some(producer);
        self.worker = Some(Worker::spawn(
            self.sample_rate,
            self.channels,
            consumer,
            self.params.clone(),
            self.shared.clone(),
        ));
        self.static_target = f32::NAN;
        true
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        _context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let target = self.params.learned_db.load(Ordering::Relaxed) + self.params.role.value().offset_db();
        if self.static_target.is_nan() {
            self.static_gain.reset(target); // first block: no ramp from 0
            self.static_target = target;
        } else if target != self.static_target {
            self.static_gain.set_target(self.sample_rate, target);
            self.static_target = target;
        }

        let learning = group::is_learning(&self.params);
        let bypass = self.params.bypass.value();
        let nch = self.channels;

        for mut frame in buffer.iter_samples() {
            if learning {
                if let Some(p) = self.producer.as_mut() {
                    // Push whole frames only, so channels never get out of step.
                    if p.slots() >= nch {
                        for s in frame.iter_mut() {
                            let _ = p.push(*s);
                        }
                    } else {
                        self.shared.overflow.store(true, Ordering::Relaxed);
                    }
                }
            }
            let g_db = self.static_gain.next() + self.params.makeup.smoothed.next();
            if !bypass {
                let g = util::db_to_gain(g_db);
                for s in frame.iter_mut() {
                    *s *= g;
                }
            }
        }
        ProcessStatus::Normal
    }
}

impl ClapPlugin for PinkMix {
    const CLAP_ID: &'static str = "io.github.flamingo-leveller.flamingo";
    const CLAP_DESCRIPTION: Option<&'static str> =
        Some("Learns a gain that sets a source just at the edge of a pink-noise reference");
    const CLAP_MANUAL_URL: Option<&'static str> = Some(Self::URL);
    const CLAP_SUPPORT_URL: Option<&'static str> = Some("https://github.com/MomoPewpew/flamingo/issues");
    const CLAP_FEATURES: &'static [ClapFeature] =
        &[ClapFeature::AudioEffect, ClapFeature::Stereo, ClapFeature::Mono, ClapFeature::Utility];
}

impl Vst3Plugin for PinkMix {
    const VST3_CLASS_ID: [u8; 16] = *b"FlamingoLevelr01";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[Vst3SubCategory::Fx, Vst3SubCategory::Tools];
}

nih_export_clap!(PinkMix);
nih_export_vst3!(PinkMix);
