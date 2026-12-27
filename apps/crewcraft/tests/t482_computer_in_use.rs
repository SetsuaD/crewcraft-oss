//! T482: a use of the computer is passed on, lying unused and not knowing are not, and the loop ends with its listener.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use crewcraft::computer_use::watch;

const LOOK: Duration = Duration::from_millis(20);

/// How often a use was passed on when the system says `idle` one after the other, and how often it was asked.
fn uses(idle: &[Option<Duration>], listens: usize) -> (usize, usize) {
    let left = RefCell::new(idle.iter());
    let (asked, used) = (Cell::new(0), Cell::new(0));
    let ask = || {
        asked.set(asked.get() + 1);
        left.borrow_mut().next().copied().flatten()
    };
    let tell = || {
        used.set(used.get() + 1);
        used.get() <= listens
    };
    watch(LOOK, ask, || asked.get() < idle.len(), tell);
    (used.get(), asked.get())
}

#[test]
fn only_a_use_since_the_last_look_is_passed_on() {
    let (now, before, long) = (Some(Duration::ZERO), Some(LOOK), Some(LOOK * 100));
    assert_eq!(uses(&[now, before, long, None, now], 9), (2, 5));
}

#[test]
fn it_ends_when_nobody_listens() {
    let now = Some(Duration::ZERO);
    assert_eq!(uses(&[now; 9], 2), (3, 3));
}
