//! Background analysis thread. The audio thread only pushes samples into a lock-free ring
//! buffer while Learn is on; everything heavy (FFT, statistics) happens here.

use crate::group;
use crate::params::PinkParams;
use flamingo_core::{BandFrames, BandStream, Config, Leveller};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
const PREVIEW_EVERY: Duration = Duration::from_millis(750);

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
    /// Seconds of audio recorded in the current/last learn pass.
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

/// State shared between audio thread, worker and editor.
#[derive(Default)]
pub struct Shared {
    pub status: Mutex<Status>,
    pub reset_request: AtomicBool,
    pub overflow: AtomicBool,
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
        params: Arc<PinkParams>,
        shared: Arc<Shared>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let handle = std::thread::Builder::new()
            .name("flamingo-analysis".into())
            .spawn(move || run(sr, channels, consumer, params, shared, stop2))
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

fn run(
    sr: f32,
    channels: usize,
    mut consumer: rtrb::Consumer<f32>,
    params: Arc<PinkParams>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
) {
    // Pink-noise calibration: ~0.2 s of work, done here so initialize() stays fast.
    let lev = Leveller::new(sr as f64);
    let mut stream = BandStream::new(lev.analyzer.clone(), channels);
    let mut frames = BandFrames::new(lev.analyzer.n_bands());
    let mut was_learning = false;
    let mut last_cfg: Option<Config> = None;
    let mut last_preview = Instant::now();
    let mut seen_reset_gen = group::reset_generation();
    set_status(&shared, |s| {
        s.state = if params.limit_hz.load(Ordering::Relaxed) > 0.0 { State::Learned } else { State::Idle }
    });

    let apply = |frames: &BandFrames, cfg: &Config| {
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
            }
            None => set_status(&shared, |s| {
                s.state = State::Silent;
                s.preview_db = None;
                s.can_recompute = false;
            }),
        }
    };

    while !stop.load(Ordering::Relaxed) {
        let learning = group::is_learning(&params);

        // Drain everything the audio thread pushed. Samples arriving just after Learn went off
        // still belong to the pass, so record while learning or on the falling edge.
        let n = consumer.slots();
        let n = n - n % channels;
        if n > 0 {
            if let Ok(chunk) = consumer.read_chunk(n) {
                let (a, b) = chunk.as_slices();
                if learning || was_learning {
                    stream.push_interleaved(a, &mut frames);
                    stream.push_interleaved(b, &mut frames);
                }
                chunk.commit_all();
            }
        }
        if shared.overflow.swap(false, Ordering::Relaxed) {
            set_status(&shared, |s| s.overflowed = true);
        }

        let gen = group::reset_generation();
        let group_reset = gen != seen_reset_gen && params.join_group.value();
        seen_reset_gen = gen;
        if shared.reset_request.swap(false, Ordering::Relaxed) || group_reset {
            frames.clear();
            stream.reset();
            params.learned_db.store(0.0, Ordering::Relaxed);
            params.limit_hz.store(0.0, Ordering::Relaxed);
            set_status(&shared, |s| *s = Status { state: State::Idle, ..Status::default() });
            // A reset discards the current pass: don't treat it as "learning just stopped"
            // (that would compute from no frames and report Silent). If learning is still on,
            // the edge below starts a fresh pass.
            was_learning = false;
            last_cfg = None;
        }

        if learning && !was_learning {
            frames.clear();
            stream.reset();
            last_preview = Instant::now();
            set_status(&shared, |s| {
                *s = Status { state: State::Learning, ..Status::default() };
            });
        }

        if learning {
            let secs = lev.analyzer.frames_to_seconds(frames.len()) as f32;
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
        } else if was_learning {
            // Learn switched off: compute and apply.
            let cfg = params.config();
            apply(&frames, &cfg);
            last_cfg = Some(cfg);
        } else if !frames.is_empty() {
            // Settings changed after learning: recompute from the recorded frames.
            let cfg = params.config();
            if last_cfg.as_ref() != Some(&cfg) {
                apply(&frames, &cfg);
                last_cfg = Some(cfg);
            }
        }

        was_learning = learning;
        std::thread::sleep(POLL);
    }
}
