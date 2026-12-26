//! The samples between the system's audio thread and the caller's. Each side holds the lock only to copy.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A device that did nothing for this long is gone. An open one, also a silent one, is called every few milliseconds.
const STILL: Duration = Duration::from_secs(2);

struct State {
    samples: VecDeque<f32>,
    /// When the device last took or brought anything.
    alive: Instant,
    broken: bool,
}

#[derive(Clone)]
pub(crate) struct Queue {
    state: Arc<Mutex<State>>,
    most: usize,
}

impl Queue {
    /// At most `most` samples wait: the oldest make room for new ones.
    pub(crate) fn new(most: usize) -> Self {
        Self { state: Arc::new(Mutex::new(State { samples: VecDeque::with_capacity(most), alive: Instant::now(), broken: false })), most }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn push(&self, samples: impl IntoIterator<Item = f32>) {
        let mut state = self.state();
        state.samples.extend(samples);
        let over = state.samples.len().saturating_sub(self.most);
        state.samples.drain(..over);
    }

    /// `count` samples, or `None` while fewer are here.
    pub(crate) fn take(&self, count: usize) -> Option<Vec<f32>> {
        let mut state = self.state();
        (state.samples.len() >= count).then(|| state.samples.drain(..count).collect())
    }

    /// For the device: `count` samples, with silence for those that are not here.
    pub(crate) fn fill(&self, count: usize) -> Vec<f32> {
        let mut state = self.state();
        let here = count.min(state.samples.len());
        let mut out: Vec<f32> = state.samples.drain(..here).collect();
        out.resize(count, 0.0);
        out
    }

    pub(crate) fn len(&self) -> usize {
        self.state().samples.len()
    }

    /// The device called.
    pub(crate) fn alive(&self) {
        self.state().alive = Instant::now();
    }

    /// The device said it is gone.
    #[cfg_attr(target_os = "linux", expect(dead_code, reason = "a sound server does not say so: its streams fall still"))]
    pub(crate) fn broken(&self) {
        self.state().broken = true;
    }

    pub(crate) fn lost(&self) -> bool {
        let state = self.state();
        state.broken || state.alive.elapsed() > STILL
    }
}
