//! What a connection carries (docs/CALLS.md, task T463): how many bits a second of pictures can be sent on it. Nobody
//! says so; it shows in what comes back. Where more is sent than goes through, packets wait on the way, so an answer takes
//! longer than it did, and in the end they are lost.
//!
//! The rate falls at once when that shows and rises slowly afterwards. The voice needs little and goes past the pictures
//! in the app, but not in the routers on the way: it is late and breaks up where the pictures fill them.

use std::time::{Duration, Instant};

/// The least it falls to, in bits a second.
const LEAST: u32 = 150_000;
/// An answer that takes this much longer than the quickest shows that packets wait, when the next one does too.
const WAITS: Duration = Duration::from_millis(100);
/// While one takes this much longer, the rate stays as it is.
const HOLDS: Duration = Duration::from_millis(40);
/// And this much shows it alone.
const WAITS_LONG: Duration = Duration::from_millis(350);
/// Loss of more than this is a connection that is too narrow. Less than that is lost on many a good one.
const LOSES: f32 = 0.1;
/// Time for what waited to go through, before the rate falls again, if it is getting better; and before it rises.
const SETTLES: Duration = Duration::from_secs(4);
/// The time after which what came back is about the rate as it is now.
const SHOWS: Duration = Duration::from_secs(2);
/// For how long the quickest answer counts, at least: the way may have changed.
const QUICKEST: Duration = Duration::from_secs(60);
/// An answer over a satellite takes this long. The first one may come when packets wait already.
const LONGEST: Duration = Duration::from_millis(700);
/// For how long the rate that was too much is remembered.
const REMEMBERS: Duration = Duration::from_secs(300);
/// While next to nothing is sent, nothing shows whether as much is still too much, and perhaps nothing is sent because the
/// rate is so low. So it is tried again after this time, and after twice as long each time that was too early.
const TRIES: Duration = Duration::from_secs(15);
/// A rate that falls this long after it did before was tried in vain; sooner, it is still the same jam.
const ANOTHER: Duration = Duration::from_secs(10);

/// What came back about the last second or so.
#[derive(Debug, Clone, Copy, Default)]
pub struct Report {
    /// The bytes of pictures that were sent, ever.
    pub sent: u64,
    /// How long the last answer took.
    pub answered: Option<Duration>,
    /// The part of the packets that did not arrive.
    pub lost: Option<f32>,
}

/// The rate for the pictures on one connection.
#[derive(Debug)]
pub struct Flow {
    most: u32,
    bits: u32,
    /// The rate that was too much, and when.
    too_much: Option<(u32, Instant)>,
    /// How long after that it is tried again when next to nothing is sent.
    tries: Duration,
    /// The rate to go back to when the try shows that it was too early, and when it began.
    trying: Option<(u32, Instant)>,
    /// The quickest answer of this minute and of the one before.
    quickest: [Option<Duration>; 2],
    minute: Option<Instant>,
    waited: Duration,
    last: Option<(Instant, u64)>,
    /// The bits a second that were sent lately.
    lately: [u32; 3],
}

impl Flow {
    /// One that is taken to carry `most` bits a second until it shows that it does not.
    pub fn new(most: u32) -> Self {
        Self {
            most,
            bits: most,
            too_much: None,
            tries: TRIES,
            trying: None,
            quickest: [None; 2],
            minute: None,
            waited: Duration::ZERO,
            last: None,
            lately: [0; 3],
        }
    }

    /// The bits a second of pictures to send at most.
    pub fn bits(&self) -> u32 {
        self.bits
    }

    /// The bytes a second at which pictures leave: a little faster than they come, so that none waits for long, but slower
    /// after the rate fell, so that what waits on the way gets through, and while more is tried.
    pub fn pace(&self, now: Instant) -> u32 {
        let fell = self.too_much.is_some_and(|(_, at)| now < at + SETTLES);
        self.bits / 32 * if fell || self.tries_now(now).is_some() { 3 } else { 5 }
    }

    /// The rate to go back to, while more is tried.
    fn tries_now(&self, now: Instant) -> Option<u32> {
        self.trying.filter(|(_, at)| now < *at + ANOTHER).map(|(bits, _)| bits)
    }

    /// Whether nothing shows that it carries less than there is to send.
    pub fn is_wide(&self) -> bool {
        self.bits >= self.most
    }

    /// Take in what came back. Call it about once a second.
    pub fn report(&mut self, now: Instant, report: Report) {
        let Some((before, sent)) = self.last.replace((now, report.sent)) else { return };
        let millis = now.saturating_duration_since(before).as_millis().max(1) as u64;
        let bits = u32::try_from(report.sent.saturating_sub(sent).saturating_mul(8_000) / millis).unwrap_or(u32::MAX);
        self.lately = [bits, self.lately[0], self.lately[1]];
        let used = self.lately.into_iter().max().unwrap_or_default();

        let waits = report.answered.map_or(Duration::ZERO, |answered| self.waits(now, answered));
        let before = std::mem::replace(&mut self.waited, waits);
        let lost = report.lost.unwrap_or_default().clamp(0.0, 1.0);
        let too_much = waits > WAITS_LONG || waits > WAITS && before > WAITS || lost > LOSES;
        let since = self.too_much.map_or(Duration::MAX, |(_, at)| now.saturating_duration_since(at));
        let better = waits < before && lost <= LOSES;
        // Where next to nothing was sent, it is others who fill the way.
        if too_much && (since >= SETTLES || !better && since >= SHOWS) && used >= LEAST / 2 {
            // What went through is what was not lost, less what waits now and did not before.
            let millis = u64::try_from(waits.saturating_sub(before).as_millis()).unwrap_or(u64::MAX).saturating_add(1_000);
            let arrived = f64::from(used) * f64::from(1.0 - lost);
            let through = u32::try_from(arrived as u64 * 1_000 / millis).unwrap_or(u32::MAX);
            let before = self.tries_now(now).unwrap_or(u32::MAX);
            let bits = (through / 10 * 8).min(before).max(LEAST.min(self.most));
            // Otherwise it is news of what was sent before the rate fell.
            if bits < self.bits {
                self.tries = match since {
                    _ if since >= REMEMBERS => TRIES,
                    _ if since >= ANOTHER => (self.tries * 2).min(REMEMBERS),
                    _ => self.tries,
                };
                self.too_much = Some((bits / 8 * 10, now));
                (self.bits, self.trying) = (bits, None);
            }
        } else if !too_much && waits <= HOLDS && since >= SETTLES {
            self.rise(now, used, since);
        }
    }

    fn rise(&mut self, now: Instant, used: u32, since: Duration) {
        let bits = self.bits;
        let fast = bits.saturating_add(bits / 16);
        let to = match self.too_much.filter(|_| since < REMEMBERS) {
            // As much was too much before. Whether it still is shows only when it is used.
            Some((limit, _)) if fast > limit / 10 * 9 => {
                if used >= bits / 2 || used > limit {
                    if bits <= limit.saturating_add(limit / 10) { bits + bits / 50 } else { fast }
                } else if since >= self.tries {
                    self.trying = Some((limit / 10 * 8, now));
                    fast
                } else {
                    bits.max(limit / 10 * 9).min(fast)
                }
            }
            _ => fast,
        };
        self.bits = to.min(self.most);
    }

    /// How much longer an answer took than the quickest does.
    fn waits(&mut self, now: Instant, answered: Duration) -> Duration {
        if self.minute.is_none_or(|minute| now >= minute + QUICKEST) {
            self.minute = Some(now);
            self.quickest = [None, self.quickest[0]];
        }
        let [this, _] = &mut self.quickest;
        *this = Some(this.map_or(answered, |quickest| quickest.min(answered)));
        let quickest = self.quickest.into_iter().flatten().fold(LONGEST, Duration::min);
        answered.saturating_sub(quickest)
    }
}
