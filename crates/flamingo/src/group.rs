//! Session-wide "Learn all" / "Reset all".
//!
//! Backend v1: process-global state. Every instance loaded from the same plugin binary in
//! the same process shares it. That covers Ardour and Reaper, which host plugins in-process.
//! It doesn't cover hosts that sandbox each plugin (Bitwig), or a mix of CLAP and VST3
//! instances (two binaries). Milestone 3 replaces this module's internals with shared memory;
//! the functions below are the interface the rest of the plugin uses.
//!
//! Instances never flip each other's Learn *parameter* (that's host-owned state). Instead,
//! an instance learns while its own Learn is on OR (it joined the group AND group learn is on).

use crate::params::PinkParams;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

static GROUP_LEARNING: AtomicBool = AtomicBool::new(false);
static RESET_GENERATION: AtomicU64 = AtomicU64::new(0);
static MEMBERS: Mutex<Vec<Weak<PinkParams>>> = Mutex::new(Vec::new());

/// Register an instance (called once, from the plugin constructor; not real-time).
pub fn register(params: &Arc<PinkParams>) {
    if let Ok(mut m) = MEMBERS.lock() {
        m.retain(|w| w.strong_count() > 0);
        m.push(Arc::downgrade(params));
    }
}

/// (instances alive, instances that follow Learn all). GUI thread only.
pub fn member_counts() -> (usize, usize) {
    let Ok(mut m) = MEMBERS.lock() else { return (0, 0) };
    m.retain(|w| w.strong_count() > 0);
    let joined = m.iter().filter_map(Weak::upgrade).filter(|p| p.join_group.value()).count();
    (m.len(), joined)
}

pub fn group_learning() -> bool {
    GROUP_LEARNING.load(Ordering::Relaxed)
}

pub fn set_group_learning(on: bool) {
    GROUP_LEARNING.store(on, Ordering::Relaxed);
}

/// Ask every joined instance to reset its learned gain.
pub fn reset_all() {
    GROUP_LEARNING.store(false, Ordering::Relaxed);
    RESET_GENERATION.fetch_add(1, Ordering::Relaxed);
}

pub fn reset_generation() -> u64 {
    RESET_GENERATION.load(Ordering::Relaxed)
}

/// Is this instance learning right now? Lock-free; safe on the audio thread.
pub fn is_learning(params: &PinkParams) -> bool {
    params.learn.value() || (params.join_group.value() && group_learning())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nih_plug::prelude::*;

    /// One test only: the group state is process-global, so parallel tests would interfere.
    #[test]
    fn learn_all_and_reset_all() {
        let a = Arc::new(PinkParams::default());
        // `b` opts out of the group.
        let b = Arc::new(PinkParams { join_group: BoolParam::new("Join Learn all", false), ..PinkParams::default() });
        register(&a);
        register(&b);
        assert_eq!(member_counts(), (2, 1));

        assert!(!is_learning(&a) && !is_learning(&b));
        set_group_learning(true);
        assert!(is_learning(&a), "joined instance follows Learn all");
        assert!(!is_learning(&b), "opted-out instance ignores Learn all");

        let g = reset_generation();
        reset_all();
        assert!(!group_learning(), "Reset all also stops group learning");
        assert_eq!(reset_generation(), g + 1);

        drop(b);
        assert_eq!(member_counts(), (1, 1), "dropped instances leave the group");
    }
}
