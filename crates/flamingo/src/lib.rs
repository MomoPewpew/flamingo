//! Flamingo plugin. See SPEC.md.
//!
//! Signal flow: in ──► [analysis tap] ──► × (learned + role) ──► × makeup ──► out
//! The tap only runs while this instance is learning *and* the transport plays, and only
//! copies samples into a ring buffer (plus transport-position markers for bus detection);
//! the analysis itself runs on a background thread (worker.rs). Learn all: group.rs.

use nih_plug::prelude::*;
use std::sync::atomic::Ordering;
use std::sync::Arc;

mod editor;
mod group;
mod params;
mod worker;

use params::PinkParams;
use group::Member;
use worker::{Segment, Shared, Worker};

/// Ring buffer length: seconds of audio the worker may fall behind before samples are dropped.
const RING_SECONDS: f32 = 2.0;
/// Capacity of the segment-marker ring (one marker per playback start / jump).
const SEGMENT_RING: usize = 1024;
/// Ramp time for learned-gain and role changes.
const GAIN_RAMP_MS: f32 = 50.0;

pub struct PinkMix {
    params: Arc<PinkParams>,
    shared: Arc<Shared>,
    /// Keeps this instance registered in the Learn all group.
    _member: Arc<Member>,
    producer: Option<rtrb::Producer<f32>>,
    segments: Option<rtrb::Producer<Segment>>,
    worker: Option<Worker>,
    /// Frames pushed to the ring so far (matches the worker's count).
    frames_pushed: u64,
    /// Transport position expected at the next block if recording continues (None: a new
    /// segment marker is needed).
    next_pos: Option<Option<i64>>,
    channels: usize,
    sample_rate: f32,
    /// Smooths learned gain + role offset (dB).
    static_gain: Smoother<f32>,
    static_target: f32,
}

impl Default for PinkMix {
    fn default() -> Self {
        let params = Arc::new(PinkParams::default());
        let shared = Arc::new(Shared::default());
        let member = Arc::new(Member { params: params.clone(), shared: shared.clone() });
        group::register(&member);
        Self {
            params,
            shared,
            _member: member,
            producer: None,
            segments: None,
            worker: None,
            frames_pushed: 0,
            next_pos: None,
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
        let (seg_producer, seg_consumer) = rtrb::RingBuffer::new(SEGMENT_RING);
        self.producer = Some(producer);
        self.segments = Some(seg_producer);
        self.frames_pushed = 0;
        self.next_pos = None;
        self.worker = Some(Worker::spawn(
            self.sample_rate,
            self.channels,
            consumer,
            seg_consumer,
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
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let target = self.params.learned_db.load(Ordering::Relaxed) + self.params.role.value().offset_db();
        if self.static_target.is_nan() {
            self.static_gain.reset(target); // first block: no ramp from 0
            self.static_target = target;
        } else if target != self.static_target {
            self.static_gain.set_target(self.sample_rate, target);
            self.static_target = target;
        }

        let transport = context.transport();
        let playing = transport.playing;
        let pos = transport.pos_samples();
        self.shared.playing.store(playing, Ordering::Relaxed);

        // Record only while learning (own Learn or a Learn all pass) and the transport plays.
        let learning = self.params.learn.value() || group::session(&self.params, &self.shared).is_some();
        let nch = self.channels;
        let n = buffer.samples();
        let mut record = false;
        if learning && playing {
            if let (Some(p), Some(seg)) = (self.producer.as_mut(), self.segments.as_mut()) {
                // Whole blocks only, so the frame count stays in step with the worker.
                if p.slots() >= n * nch && seg.slots() >= 1 {
                    if self.next_pos != Some(pos) {
                        let _ = seg.push((self.frames_pushed, pos.unwrap_or(-1)));
                    }
                    record = true;
                    self.frames_pushed += n as u64;
                    self.next_pos = Some(pos.map(|p| p + n as i64));
                } else {
                    self.shared.overflow.store(true, Ordering::Relaxed);
                    self.next_pos = None;
                }
            }
        } else {
            self.next_pos = None;
        }

        let bypass = self.params.bypass.value();
        for mut frame in buffer.iter_samples() {
            if record {
                if let Some(p) = self.producer.as_mut() {
                    for s in frame.iter_mut() {
                        let _ = p.push(*s);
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
