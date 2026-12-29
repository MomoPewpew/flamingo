//! Background analysis thread. The audio thread only pushes samples into a lock-free ring
//! buffer while this instance is learning and the transport plays; everything heavy (FFT,
//! statistics, envelopes for bus detection) happens here.

use crate::group;
use crate::params::{LearnPass, PinkParams};
use flamingo_core::detect::{EnvelopeBuilder, BLOCK_SECONDS};
use flamingo_core::{BandFrames, BandStream, Config, Leveller};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
const PREVIEW_EVERY: Duration = Duration::from_millis(750);
/// The transport must stay stopped this long before a Learn all pass ends (lets every
/// instance drain its last samples first).
const STOP_GRACE: Duration = Duration::from_millis(300);

#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Starting,
    Idle,
    Learning,
    Learned,
    Silent,
}

/// What the editor shows. Written by the worker, read by the GUI thread.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub state: State,
    /// "" for the instance's own Learn, otherwise e.g. "Learn all, pass 2".
    pub session_label: String,
    /// Seconds of audio recorded in the current/last pass.
    pub seconds: f32,
    /// Gain the current recording would give (while learning).
    pub preview_db: Option<f32>,
    pub set_by: &'static str,
    pub active_pct: f32,
    /// Recorded frames are available, so settings changes recompute without re-learning.
    pub can_recompute: bool,
    /// The ring buffer overflowed at some point (worker fell behind); some audio was skipped.
    pub overflowed: bool,
}

/// Envelope recorded during a Learn all pass, for bus detection.
#[derive(Default)]
pub struct EnvSlot {
    /// Group generation of the session this envelope belongs to.
    pub gen: u64,
    pub builder: Option<EnvelopeBuilder>,
    /// (Total gain during the session)², linear: input → output power factor.
    pub out_power_gain: f64,
}

/// State shared between audio thread, worker, editor and the group.
#[derive(Default)]
pub struct Shared {
    pub status: Mutex<Status>,
    pub reset_request: AtomicBool,
    pub overflow: AtomicBool,
    /// Transport playing, as last seen by the audio thread.
    pub playing: AtomicBool,
    /// Detected Learn all pass for Auto mode (0 = not detected yet → 1).
    pub auto_pass: AtomicU8,
    /// Human-readable detection result.
    pub auto_info: Mutex<String>,
    pub env: Mutex<EnvSlot>,
}

/// Recording segment marker from the audio thread: ring frame index where a contiguous
/// stretch of transport positions starts, and its transport position (-1 if unknown).
pub type Segment = (u64, i64);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Session {
    Own,
    Group { gen: u64, pass: u8 },
}

pub struct Worker {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn spawn(
        sr: f32,
        channels: usize,
        consumer: rtrb::Consumer<f32>,
        segments: rtrb::Consumer<Segment>,
        params: Arc<PinkParams>,
        shared: Arc<Shared>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let handle = std::thread::Builder::new()
            .name("flamingo-analysis".into())
            .spawn(move || run(sr, channels, consumer, segments, params, shared, stop2))
            .expect("spawn analysis thread");
        Self { stop, handle: Some(handle) }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn set_status(shared: &Shared, f: impl FnOnce(&mut Status)) {
    if let Ok(mut s) = shared.status.lock() {
        f(&mut s);
    }
}

/// Current total gain (learned + makeup + role) as a linear power factor.
fn out_power_gain(params: &PinkParams) -> f64 {
    let db = params.learned_db.load(Ordering::Relaxed) + params.makeup.value() + params.role.value().offset_db();
    10f64.powf(db as f64 / 10.0)
}

fn run(
    sr: f32,
    channels: usize,
    mut consumer: rtrb::Consumer<f32>,
    mut seg_consumer: rtrb::Consumer<Segment>,
    params: Arc<PinkParams>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
) {
    // Pink-noise calibration: ~0.2 s of work, done here so initialize() stays fast.
    let lev = Leveller::new(sr as f64);
    let an = lev.analyzer.clone();
    let mut stream = BandStream::new(an.clone(), channels);
    let mut frames = BandFrames::new(an.n_bands());
    let mut current: Option<Session> = None;
    let mut last_cfg: Option<Config> = None;
    let mut last_preview = Instant::now();
    let mut seen_reset_gen = group::reset_generation();
    let mut stopped_since: Option<Instant> = None;

    // Ring bookkeeping for mapping analysis frames to transport positions.
    let mut consumed: u64 = 0; // frames (per-channel samples) taken from the ring so far
    let mut base: u64 = 0; // ring frame index where the current session's stream starts
    let mut segments: Vec<Segment> = Vec::new();
    let mut mapped: usize = 0; // analysis frames already added to the envelope

    set_status(&shared, |s| {
        s.state = if params.limit_hz.load(Ordering::Relaxed) > 0.0 { State::Learned } else { State::Idle }
    });

    let apply = |frames: &BandFrames, cfg: &Config| -> bool {
        match lev.learn(frames, cfg) {
            Some(l) => {
                params.learned_db.store(l.gain_db as f32, Ordering::Relaxed);
                params.limit_hz.store(l.limit_band_hz as f32, Ordering::Relaxed);
                set_status(&shared, |s| {
                    s.state = State::Learned;
                    s.preview_db = None;
                    s.set_by = l.set_by.name();
                    s.active_pct = (100.0 * l.active) as f32;
                    s.can_recompute = true;
                });
                true
            }
            None => {
                set_status(&shared, |s| {
                    s.state = State::Silent;
                    s.preview_db = None;
                    s.can_recompute = false;
                });
                false
            }
        }
    };

    while !stop.load(Ordering::Relaxed) {
        // 1. Drain audio and segment markers. Samples belong to the current session (the
        //    audio thread only pushes while recording); with no session they're dropped.
        while let Ok(s) = seg_consumer.pop() {
            segments.push(s);
        }
        let n = consumer.slots();
        let n = n - n % channels;
        if n > 0 {
            if let Ok(chunk) = consumer.read_chunk(n) {
                let (a, b) = chunk.as_slices();
                if current.is_some() {
                    stream.push_interleaved(a, &mut frames);
                    stream.push_interleaved(b, &mut frames);
                }
                chunk.commit_all();
            }
            consumed += (n / channels) as u64;
        }
        if shared.overflow.swap(false, Ordering::Relaxed) {
            set_status(&shared, |s| s.overflowed = true);
        }

        // 2. Map new frames to transport positions for the bus-detection envelope.
        if let Some(Session::Group { .. }) = current {
            if let Ok(mut env) = shared.env.lock() {
                if let Some(builder) = env.builder.as_mut() {
                    while mapped < frames.len() {
                        let centre = base + (mapped * an.hop + an.n_fft / 2) as u64;
                        if let Some(&(start, pos)) = segments.iter().rev().find(|(s, _)| *s <= centre) {
                            if pos >= 0 {
                                builder.add(pos as f64 + (centre - start) as f64, frames.row(mapped));
                            }
                        }
                        mapped += 1;
                    }
                }
            }
        }

        // 3. Resets (own button, or Reset all for instances taking part in Learn all).
        let gen = group::reset_generation();
        let group_reset = gen != seen_reset_gen && params.learn_pass.value() != LearnPass::Off;
        seen_reset_gen = gen;
        if shared.reset_request.swap(false, Ordering::Relaxed) || group_reset {
            frames.clear();
            stream.reset();
            current = None; // discard the running session, if any
            params.learned_db.store(0.0, Ordering::Relaxed);
            params.limit_hz.store(0.0, Ordering::Relaxed);
            set_status(&shared, |s| *s = Status { state: State::Idle, ..Status::default() });
            last_cfg = None;
        }

        // 4. Session edges.
        let desired = if params.learn.value() {
            Some(Session::Own)
        } else {
            group::session(&params, &shared).map(|(gen, pass)| Session::Group { gen, pass })
        };
        if desired != current {
            if let Some(old) = current.take() {
                let keep = match old {
                    Session::Own => true,
                    Session::Group { gen, pass } => {
                        // Cancelled pass, or an Auto instance that turned out to be a bus
                        // (it learns in a later pass, on its sources' new gains): discard.
                        !group::is_discarded(gen)
                            && !(params.learn_pass.value() == LearnPass::Auto
                                && shared.auto_pass.load(Ordering::SeqCst).max(1) != pass)
                    }
                };
                if keep {
                    let cfg = params.config();
                    apply(&frames, &cfg);
                    last_cfg = Some(cfg);
                } else {
                    frames.clear();
                    let learned = params.limit_hz.load(Ordering::Relaxed) > 0.0;
                    set_status(&shared, |s| {
                        s.state = if learned { State::Learned } else { State::Idle };
                        s.preview_db = None;
                    });
                }
            }
            if let Some(new) = desired {
                frames.clear();
                stream.reset();
                base = consumed;
                mapped = 0;
                // Keep only the segment marker that covers `base`, plus later ones.
                if let Some(i) = segments.iter().rposition(|(s, _)| *s <= base) {
                    segments.drain(..i);
                }
                let label = match new {
                    Session::Own => String::new(),
                    Session::Group { pass, .. } => format!("Learn all, pass {pass}"),
                };
                if let Session::Group { gen, .. } = new {
                    if let Ok(mut env) = shared.env.lock() {
                        *env = EnvSlot {
                            gen,
                            builder: Some(EnvelopeBuilder::new(an.n_bands(), BLOCK_SECONDS * sr as f64)),
                            out_power_gain: out_power_gain(&params),
                        };
                    }
                }
                last_preview = Instant::now();
                set_status(&shared, |s| {
                    *s = Status { state: State::Learning, session_label: label, overflowed: s.overflowed, ..Status::default() };
                });
            }
            current = desired;
            stopped_since = None;
        }

        // 5. While learning: progress + preview; in Learn all, end the pass when playback stops.
        match current {
            Some(session) => {
                let secs = an.frames_to_seconds(frames.len()) as f32;
                let preview = if last_preview.elapsed() >= PREVIEW_EVERY && !frames.is_empty() {
                    last_preview = Instant::now();
                    Some(lev.learn(&frames, &params.config()).map(|l| l.gain_db as f32))
                } else {
                    None
                };
                set_status(&shared, |s| {
                    s.seconds = secs;
                    if let Some(p) = preview {
                        s.preview_db = p;
                    }
                });
                if let Session::Group { gen, .. } = session {
                    if shared.playing.load(Ordering::Relaxed) {
                        group::mark_played();
                        stopped_since = None;
                    } else if group::played() {
                        let since = *stopped_since.get_or_insert_with(Instant::now);
                        if since.elapsed() >= STOP_GRACE {
                            group::finish_pass(gen);
                        }
                    }
                }
            }
            None => {
                // Settings changed after learning: recompute from the recorded frames.
                if !frames.is_empty() {
                    let cfg = params.config();
                    if last_cfg.as_ref() != Some(&cfg) {
                        apply(&frames, &cfg);
                        last_cfg = Some(cfg);
                    }
                }
            }
        }

        std::thread::sleep(POLL);
    }
}
