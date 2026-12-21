use std::fmt;

use super::{Condvar, Mutex};

/// `std::sync::Barrier` on this module's `Mutex` and `Condvar`.
pub struct Barrier {
    state: Mutex<(usize, usize)>,
    turned: Condvar,
    parties: usize,
}

/// Whether this thread was the one that let the others through.
#[derive(Debug, Clone, Copy)]
pub struct BarrierWaitResult(bool);

impl BarrierWaitResult {
    pub fn is_leader(&self) -> bool {
        self.0
    }
}

impl Barrier {
    pub const fn new(n: usize) -> Self {
        Self { state: Mutex::new((0, 0)), turned: Condvar::new(), parties: n }
    }

    #[track_caller]
    pub fn wait(&self) -> BarrierWaitResult {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let generation = state.1;
        state.0 += 1;
        if state.0 < self.parties {
            let _state = self
                .turned
                .wait_while(state, |(_, current)| *current == generation)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            BarrierWaitResult(false)
        } else {
            *state = (0, generation.wrapping_add(1));
            self.turned.notify_all();
            BarrierWaitResult(true)
        }
    }
}

impl fmt::Debug for Barrier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Barrier").finish_non_exhaustive()
    }
}
