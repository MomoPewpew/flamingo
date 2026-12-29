//! Session-wide "Learn all": passes, transport-following, and automatic bus detection.
//!
//! Backend v1: process-global state. Every instance loaded from the same plugin binary in
//! the same process shares it. That covers Ardour and Reaper, which host plugins in-process.
//! It doesn't cover hosts that sandbox each plugin (Bitwig), or a mix of CLAP and VST3
//! instances (two binaries). Milestone 3 replaces this module's internals with shared memory.
//!
//! How Learn all works:
//! * Every instance has a pass: Off, 1, 2, 3 or Auto. Learn all arms the lowest pass.
//! * Instances in the armed pass record while the transport plays. When playback stops
//!   (or someone presses Finish pass), the pass ends: its instances compute their gains and
//!   the next pass is armed. Play the song again for each pass.
//! * Auto instances all record in pass 1. At the end of pass 1, bus detection
//!   (flamingo_core::detect) checks whose input is a mix of other instances' outputs. Those
//!   are buses: they discard the pass-1 recording and learn in pass 2 (or 3 for a bus of
//!   buses), after their sources have their new gains.
//!
//! Instances never write each other's *parameters* (host-owned state); they share atomics.
//! Every session (one instance learning in one pass) is identified by a generation number,
//! so a pass ending is seen as an edge even if the instance immediately joins the next pass.

use crate::params::{LearnPass, PinkParams};
use crate::worker::Shared;
use flamingo_core::detect::{self, Member as DetectMember};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::SeqCst};
use std::sync::{Arc, Mutex, Weak};

/// One plugin instance, as the group sees it.
pub struct Member {
    pub params: Arc<PinkParams>,
    pub shared: Arc<Shared>,
}

static MEMBERS: Mutex<Vec<Weak<Member>>> = Mutex::new(Vec::new());
/// Armed pass (0 = idle).
static PASS: AtomicU8 = AtomicU8::new(0);
/// Increments on every pass change; identifies sessions.
static GEN: AtomicU64 = AtomicU64::new(0);
/// Sessions with a generation ≤ this were cancelled: discard instead of applying.
static DISCARD_GEN: AtomicU64 = AtomicU64::new(0);
/// The transport has played during the armed pass.
static PLAYED: AtomicBool = AtomicBool::new(false);
static RESET_GEN: AtomicU64 = AtomicU64::new(0);
/// Serialises pass transitions (several workers may notice the transport stop at once).
static TRANSITION: Mutex<()> = Mutex::new(());
static MESSAGE: Mutex<String> = Mutex::new(String::new());

pub fn register(m: &Arc<Member>) {
    if let Ok(mut v) = MEMBERS.lock() {
        v.retain(|w| w.strong_count() > 0);
        v.push(Arc::downgrade(m));
    }
}

pub fn members() -> Vec<Arc<Member>> {
    let Ok(mut v) = MEMBERS.lock() else { return Vec::new() };
    v.retain(|w| w.strong_count() > 0);
    v.iter().filter_map(Weak::upgrade).collect()
}

fn set_message(msg: String) {
    if let Ok(mut m) = MESSAGE.lock() {
        *m = msg;
    }
}

pub fn message() -> String {
    MESSAGE.lock().map(|m| m.clone()).unwrap_or_default()
}

/// The pass an instance learns in. `during_pass_one`: Auto instances record in pass 1
/// (for detection); afterwards they use their detected pass.
fn pass_of(params: &PinkParams, shared: &Shared, during_pass_one: bool) -> Option<u8> {
    match params.learn_pass.value() {
        LearnPass::Off => None,
        LearnPass::P1 => Some(1),
        LearnPass::P2 => Some(2),
        LearnPass::P3 => Some(3),
        LearnPass::Auto if during_pass_one => Some(1),
        LearnPass::Auto => Some(shared.auto_pass.load(SeqCst).max(1)),
    }
}

/// (armed pass, generation). Pass 0 = idle.
pub fn state() -> (u8, u64) {
    (PASS.load(SeqCst), GEN.load(SeqCst))
}

/// The group session this instance belongs to right now, as (generation, pass).
/// Lock-free: safe on the audio thread.
pub fn session(params: &PinkParams, shared: &Shared) -> Option<(u64, u8)> {
    let (pass, gen) = state();
    if pass == 0 {
        return None;
    }
    (pass_of(params, shared, pass == 1) == Some(pass)).then_some((gen, pass))
}

pub fn is_discarded(gen: u64) -> bool {
    gen <= DISCARD_GEN.load(SeqCst)
}

pub fn mark_played() {
    PLAYED.store(true, SeqCst);
}

pub fn played() -> bool {
    PLAYED.load(SeqCst)
}

pub fn reset_generation() -> u64 {
    RESET_GEN.load(SeqCst)
}

/// Highest pass any instance is known to need (Auto counts as 1 until detected).
pub fn planned_passes() -> u8 {
    members().iter().filter_map(|m| pass_of(&m.params, &m.shared, false)).max().unwrap_or(0)
}

/// Arm the first pass.
pub fn start() {
    let _t = TRANSITION.lock();
    if PASS.load(SeqCst) != 0 {
        return;
    }
    let first = members().iter().filter_map(|m| pass_of(&m.params, &m.shared, true)).min();
    match first {
        Some(p) => {
            PLAYED.store(false, SeqCst);
            GEN.fetch_add(1, SeqCst);
            PASS.store(p, SeqCst);
            set_message(format!("Pass {p}: play the song, stop playback when done."));
        }
        None => set_message("No instance takes part in Learn all (all set to Off).".into()),
    }
}

/// End the pass with generation `gen` (ignored if that pass already ended) and arm the next.
pub fn finish_pass(gen: u64) {
    let _t = TRANSITION.lock();
    let (pass, cur) = state();
    if pass == 0 || cur != gen {
        return;
    }
    let ms = members();
    let mut detected = String::new();
    if pass == 1 {
        detected = run_detection(&ms, gen);
    }
    let next = ms.iter().filter_map(|m| pass_of(&m.params, &m.shared, false)).filter(|&q| q > pass).min();
    PLAYED.store(false, SeqCst);
    // auto_pass was stored above; bump GEN before PASS so no one sees the new pass with
    // the old generation.
    GEN.fetch_add(1, SeqCst);
    PASS.store(next.unwrap_or(0), SeqCst);
    set_message(match next {
        Some(n) => format!("Pass {pass} done.{detected} Pass {n}: play the song again, stop when done."),
        None => format!("Pass {pass} done.{detected} Learn all finished."),
    });
}

/// Stop Learn all without applying the armed pass.
pub fn cancel() {
    let _t = TRANSITION.lock();
    if PASS.load(SeqCst) == 0 {
        return;
    }
    DISCARD_GEN.store(GEN.load(SeqCst), SeqCst);
    GEN.fetch_add(1, SeqCst);
    PASS.store(0, SeqCst);
    PLAYED.store(false, SeqCst);
    set_message("Learn all cancelled; the current pass was discarded.".into());
}

/// Cancel Learn all and clear every participating instance's learned gain.
pub fn reset_all() {
    cancel();
    RESET_GEN.fetch_add(1, SeqCst);
    set_message("All participating instances reset.".into());
}

/// Bus detection over the instances that recorded in pass 1 (generation `gen`).
/// Stores each Auto instance's detected pass; returns a short summary for the message.
fn run_detection(ms: &[Arc<Member>], gen: u64) -> String {
    let mut idx = Vec::new();
    let mut data = Vec::new();
    for (i, m) in ms.iter().enumerate() {
        let Ok(env) = m.shared.env.lock() else { continue };
        if env.gen == gen {
            if let Some(b) = env.builder.as_ref().filter(|b| !b.is_empty()) {
                idx.push(i);
                data.push(DetectMember { input: b.finish(), out_power_gain: env.out_power_gain });
            }
        }
    }
    let verdicts = detect::detect(&data);
    let mut buses = 0;
    for (m_i, m) in ms.iter().enumerate() {
        if m.params.learn_pass.value() != LearnPass::Auto {
            continue;
        }
        let (pass, info) = match idx.iter().position(|&i| i == m_i) {
            Some(d) => {
                let v = &verdicts[d];
                if v.pass > 1 {
                    buses += 1;
                    (v.pass, format!("bus → pass {} ({} sources, fit {:.2})", v.pass, v.children.len(), v.r2))
                } else {
                    (1, "track (pass 1)".to_string())
                }
            }
            None => (1, "no audio in pass 1 → treated as a track".to_string()),
        };
        m.shared.auto_pass.store(pass, SeqCst);
        if let Ok(mut s) = m.shared.auto_info.lock() {
            *s = info;
        }
    }
    match buses {
        0 => " No buses detected.".into(),
        1 => " 1 bus detected.".into(),
        n => format!(" {n} buses detected."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nih_plug::prelude::*;

    fn member(pass: LearnPass) -> Arc<Member> {
        let params = Arc::new(PinkParams { learn_pass: EnumParam::new("Learn all pass", pass), ..PinkParams::default() });
        let m = Arc::new(Member { params, shared: Arc::new(Shared::default()) });
        register(&m);
        m
    }

    /// One test only: the group state is process-global.
    #[test]
    fn passes_and_cancel() {
        let auto = member(LearnPass::Auto);
        let off = member(LearnPass::Off);
        let p2 = member(LearnPass::P2);

        start();
        let (pass, g1) = state();
        assert_eq!(pass, 1);
        assert!(session(&auto.params, &auto.shared).is_some(), "Auto records in pass 1");
        assert!(session(&off.params, &off.shared).is_none());
        assert!(session(&p2.params, &p2.shared).is_none());

        // No envelopes recorded: detection treats Auto as a track; next pass is 2.
        finish_pass(g1);
        let (pass, g2) = state();
        assert_eq!(pass, 2);
        assert!(g2 > g1);
        assert_eq!(auto.shared.auto_pass.load(SeqCst), 1);
        assert!(session(&auto.params, &auto.shared).is_none());
        assert!(session(&p2.params, &p2.shared).is_some());

        finish_pass(g1); // stale generation: ignored
        assert_eq!(state().0, 2);

        cancel();
        assert_eq!(state().0, 0);
        assert!(is_discarded(g2), "cancelled pass is discarded");
        assert!(!is_discarded(g2 + 1));
    }
}
