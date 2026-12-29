//! T463: what a connection carries, told by what comes back.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::{Duration, Instant};

use crewcraft_media_pace::{Flow, Pace, Report};

const MOST: u32 = 10_000_000;

struct Line {
    flow: Flow,
    now: Instant,
    sent: u64,
}

impl Line {
    fn new() -> Self {
        Self { flow: Flow::new(MOST), now: Instant::now(), sent: 0 }
    }

    /// So many seconds in which `bits` are sent, answers take `millis`, and a part is `lost`.
    fn goes(&mut self, seconds: usize, bits: u32, millis: u64, lost: f32) -> u32 {
        for _ in 0..seconds {
            self.now += Duration::from_secs(1);
            self.sent += u64::from(bits / 8);
            self.flow.report(self.now, Report { sent: self.sent, answered: Some(Duration::from_millis(millis)), lost: Some(lost) });
        }
        self.flow.bits()
    }
}

#[test]
fn it_falls_when_answers_take_longer_and_when_much_is_lost() {
    // Slow answers alone are no sign: some ways are long. Nor is one late answer, or a little loss.
    let mut line = Line::new();
    assert_eq!(line.goes(60, 3_000_000, 250, 0.03), MOST);
    line.goes(1, 3_000_000, 500, 0.0);
    assert_eq!(line.goes(5, 3_000_000, 250, 0.0), MOST);
    assert!(line.flow.is_wide());
    // Two are.
    let bits = line.goes(2, 3_000_000, 420, 0.0);
    assert!(bits < 3_000_000 && !line.flow.is_wide(), "{bits}");

    let mut line = Line::new();
    line.goes(5, 3_000_000, 40, 0.0);
    // A tenth of it arrives.
    let bits = line.goes(1, 3_000_000, 40, 0.9);
    assert!(bits < 350_000, "{bits}");
    let mut line = Line::new();
    line.goes(5, 3_000_000, 40, 0.0);
    assert!(line.goes(1, 3_000_000, 900, 0.0) < 2_000_000, "one answer that takes this long is enough");
}

#[test]
fn it_does_not_fall_for_what_others_send() {
    let mut line = Line::new();
    assert_eq!(line.goes(30, 10_000, 40, 0.0), MOST);
    assert_eq!(line.goes(30, 10_000, 900, 0.5), MOST);
}

#[test]
fn it_never_falls_below_what_shows_whether_it_gets_better() {
    let mut line = Line::new();
    line.goes(5, 3_000_000, 40, 0.0);
    let mut least = line.flow.bits();
    for _ in 0..60 {
        least = line.goes(1, least, 2_000, 0.9);
    }
    assert!(least > 50_000 && least < 300_000, "{least}");
}

#[test]
fn it_rises_again_slowly_near_what_was_too_much() {
    let mut line = Line::new();
    line.goes(5, 2_000_000, 40, 0.0);
    let low = line.goes(2, 2_000_000, 400, 0.0);
    // Nothing is sent that would show whether it carries more: it stays below what was too much.
    let idle = line.goes(14, 20_000, 40, 0.0);
    assert!(idle >= low && idle < 1_700_000, "{low} {idle}");
    // It is used, and nothing comes of it.
    let bits = line.goes(120, idle, 40, 0.0);
    assert!(bits > idle * 2, "{idle} {bits}");
}

#[test]
fn it_tries_again_later_each_time() {
    let mut line = Line::new();
    line.goes(5, 2_000_000, 40, 0.0);
    let mut before = 0;
    for _ in 0..3 {
        line.goes(2, 2_000_000, 400, 0.0);
        let mut seconds = 0;
        while line.goes(1, 20_000, 40, 0.0) < 1_900_000 {
            seconds += 1;
            assert!(seconds < 300);
        }
        assert!(seconds > before + 5, "{before} {seconds}");
        before = seconds;
    }
}

#[test]
fn a_try_that_fails_ends_where_it_began() {
    let mut line = Line::new();
    line.goes(5, 1_000_000, 40, 0.0);
    let low = line.goes(2, 1_000_000, 400, 0.0);
    assert!((0..200).any(|_| line.goes(1, 20_000, 40, 0.0) >= 3_000_000));
    let slow = line.flow.pace(line.now);
    assert!(line.goes(2, 3_000_000, 400, 0.0) <= low);
    // One that went well for a while is no try any more: what is too much later is measured.
    let mut line = Line::new();
    line.goes(5, 1_000_000, 40, 0.0);
    let low = line.goes(2, 1_000_000, 400, 0.0);
    assert!((0..200).any(|_| line.goes(1, 20_000, 40, 0.0) >= 3_000_000));
    line.goes(20, 3_000_000, 40, 0.0);
    assert!(line.goes(2, 3_000_000, 40, 0.3) > low + low / 2);
    // What is used is no try.
    let mut line = Line::new();
    line.goes(5, 3_000_000, 40, 0.0);
    assert!((0..20).any(|_| line.goes(1, 3_000_000, 40, 0.3) <= 3_000_000));
    line.goes(60, 3_000_000, 40, 0.0);
    assert!(u64::from(line.flow.pace(line.now)) * 8 > u64::from(line.flow.bits()) && slow * 8 < 3_000_000);
}

#[test]
fn another_way_has_another_quickest_answer() {
    let mut line = Line::new();
    line.goes(60, 3_000_000, 20, 0.0);
    // From the office to a phone's network: every answer takes longer now, whatever is sent.
    line.goes(130, 200_000, 200, 0.0);
    let before = line.flow.bits();
    assert!(line.goes(60, 200_000, 200, 0.0) > before);
}

#[test]
fn the_pace_says_how_long_what_waits_takes() {
    let mut pace = Pace::new(1_000_000);
    (0..500).for_each(|n| pace.push(1_000, n));
    assert_eq!(pace.behind(), Duration::from_millis(500));
    pace.set_rate(100_000);
    assert_eq!(pace.behind(), Duration::from_secs(5));
}
