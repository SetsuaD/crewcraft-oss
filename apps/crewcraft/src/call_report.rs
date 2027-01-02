//! How the sound of the call this app is in goes: what the person is told while the connection is poor (task T581), and
//! what the app tells the server when it leaves the call, for the counts an operator reads to see why calls fail (task
//! T580; docs/CALLS.md).
//!
//! Owns: [`Stay`], one for each time in a call, which the call's thread (`call_sound`) keeps up to date and the worker
//! asks for its report on the way out. It holds times and numbers, never anything that was said or shown.

use std::time::{Duration, Instant};

use crewcraft_call_media::Carried;
use crewcraft_proto::call_report::{CallReport, Reached, Worked};
use crewcraft_ui_model::{DeviceTrouble, PoorConnection};

/// How long the connection is watched before it is judged.
pub const LOOK: Duration = Duration::from_secs(5);
/// Whoever hangs up with the connection gone for this long had their call cut off.
pub const GONE: Duration = Duration::from_secs(3);
/// From this part of the voice on that went missing, one in so many frames, words are lost.
const MISSING_PART: u64 = 20;
/// Frames of the others from which on a part of them says something: a second of one voice.
const ENOUGH: u64 = 50;
/// From this round trip on people talk over each other.
const SLOW: Duration = Duration::from_millis(400);

/// What was bad about what the connection carried since the last look.
pub fn poor(carried: &Carried) -> PoorConnection {
    let all = carried.played + carried.missing;
    PoorConnection {
        said: carried.sent_lost.is_some_and(|lost| lost * MISSING_PART as f32 >= 1.0),
        heard: all >= ENOUGH && carried.missing * MISSING_PART >= all,
        late: carried.round_trip.is_some_and(|took| took >= SLOW),
    }
}

/// One time in a call.
#[derive(Debug, Clone)]
pub struct Stay {
    since: Instant,
    answered: bool,
    /// How long it took until there was a connection.
    first: Option<Duration>,
    /// Since when there is none any more.
    down: Option<Instant>,
    /// When the connection was last looked at, or came.
    looked: Instant,
    cuts: u16,
    connected: Duration,
    poor: Duration,
    /// What the last look saw, and what the person is told.
    seen: PoorConnection,
    told: PoorConnection,
    microphone: Worked,
    speaker: Worked,
}

impl Stay {
    pub fn new(now: Instant) -> Self {
        Self {
            since: now,
            answered: false,
            first: None,
            down: None,
            looked: now,
            cuts: 0,
            connected: Duration::ZERO,
            poor: Duration::ZERO,
            seen: PoorConnection::default(),
            told: PoorConnection::default(),
            microphone: Worked::No,
            speaker: Worked::No,
        }
    }

    /// The media server answered.
    pub fn answered(&mut self) {
        self.answered = true;
    }

    /// The connection is there (`up`), or is not. `carried` says what it carried since it was last asked; it is asked when
    /// the connection comes, and then every `LOOK`.
    pub fn connection(&mut self, now: Instant, up: bool, carried: impl FnOnce() -> Carried) {
        if !up {
            if self.first.is_some() {
                self.down.get_or_insert(now);
            }
            (self.seen, self.told) = Default::default();
            return;
        }
        let came_back = self.down.take().is_some();
        self.cuts = self.cuts.saturating_add(u16::from(came_back));
        if came_back || self.first.is_none() {
            // What was lost while there was no connection says nothing about this one.
            carried();
            self.first.get_or_insert(now.saturating_duration_since(self.since));
            self.looked = now;
            return;
        }
        let looked_at = now.saturating_duration_since(self.looked);
        if looked_at >= LOOK {
            self.looked = now;
            // A computer that slept heard nothing in that time.
            let looked_at = looked_at.min(LOOK * 2);
            self.connected += looked_at;
            let (now, before) = (poor(&carried()), self.seen);
            if now != PoorConnection::default() {
                self.poor += looked_at;
            }
            // One bad moment is not told, nor is one good moment the end of it.
            let twice = |now: bool, before: bool, told: bool| if now == before { now } else { told };
            self.told = PoorConnection {
                said: twice(now.said, before.said, self.told.said),
                heard: twice(now.heard, before.heard, self.told.heard),
                late: twice(now.late, before.late, self.told.late),
            };
            self.seen = now;
        }
    }

    /// What the person is told of the connection: what the last two looks saw both.
    pub fn poor_now(&self) -> PoorConnection {
        self.told
    }

    /// Whether the microphone and the speaker are open, and if not, why.
    pub fn devices(&mut self, microphone: (bool, Option<&DeviceTrouble>), speaker: (bool, Option<&DeviceTrouble>)) {
        for (worked, (open, trouble)) in [(&mut self.microphone, microphone), (&mut self.speaker, speaker)] {
            *worked = match (*worked, open, trouble) {
                (Worked::Yes, ..) | (_, true, _) => Worked::Yes,
                (_, _, Some(DeviceTrouble::Denied)) => Worked::Denied,
                _ => Worked::No,
            };
        }
    }

    /// What there is to say when the person is out of the call. With the connection just gone, `left` says whether they
    /// went themself, or were taken out of the call, which ends the connection first.
    pub fn report(&self, now: Instant, left: bool) -> CallReport {
        let cut_off = left && self.down.is_some_and(|down| now.saturating_duration_since(down) >= GONE);
        let reached = match (self.first, self.answered) {
            (Some(_), _) => Reached::Connected,
            (None, true) => Reached::Answer,
            (None, false) => Reached::Nothing,
        };
        let waited = self.first.unwrap_or_else(|| now.saturating_duration_since(self.since));
        let seconds = |time: Duration| u32::try_from(time.as_secs()).unwrap_or(u32::MAX);
        CallReport {
            reached,
            waited_ms: u32::try_from(waited.as_millis()).unwrap_or(u32::MAX),
            connected_s: seconds(self.connected),
            poor_s: seconds(self.poor),
            cuts: self.cuts.saturating_add(u16::from(cut_off)),
            microphone: self.microphone,
            speaker: self.speaker,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const GOOD: Carried = Carried { played: 240, missing: 4, sent_lost: Some(0.01), round_trip: Some(Duration::from_millis(80)) };

    #[test]
    fn a_connection_is_poor_when_words_go_missing_either_way_or_come_late() {
        let fine = PoorConnection::default();
        assert_eq!((poor(&GOOD), poor(&Carried::default())), (fine, fine));
        assert_eq!(poor(&Carried { missing: 40, ..GOOD }), PoorConnection { heard: true, ..fine });
        assert_eq!(poor(&Carried { sent_lost: Some(0.2), ..GOOD }), PoorConnection { said: true, ..fine });
        assert_eq!(poor(&Carried { round_trip: Some(Duration::from_secs(1)), ..GOOD }), PoorConnection { late: true, ..fine });
        // Three frames of somebody who coughed.
        assert_eq!(poor(&Carried { played: 2, missing: 1, ..GOOD }), fine);
    }

    #[test]
    fn the_person_is_told_what_lasts() {
        let start = Instant::now();
        let mut stay = Stay::new(start);
        stay.connection(start, true, || GOOD);
        let mut seconds = 0;
        let mut look = |stay: &mut Stay, sent_lost: f32, missing: u64| {
            seconds += 5;
            stay.connection(start + Duration::from_secs(seconds), true, || Carried { sent_lost: Some(sent_lost), missing, ..GOOD });
            (stay.poor_now().said, stay.poor_now().heard)
        };
        let told = [(0.2, 0), (0.0, 0), (0.2, 0), (0.2, 90), (0.2, 90), (0.0, 90), (0.2, 90), (0.0, 90), (0.0, 0), (0.0, 0)]
            .map(|(lost, missing)| look(&mut stay, lost, missing));
        let (none, said, both, heard) = ((false, false), (true, false), (true, true), (false, true));
        assert_eq!(told, [none, none, none, said, both, both, both, both, heard, none]);
        // Without a connection there is something else to say.
        look(&mut stay, 0.2, 0);
        assert_eq!(look(&mut stay, 0.2, 0), said);
        stay.connection(start + Duration::from_secs(999), false, || GOOD);
        assert_eq!(stay.poor_now(), PoorConnection::default());
    }

    #[test]
    fn a_stay_says_how_far_it_came_and_what_it_had() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut stay = Stay::new(start);
        stay.connection(at(1), false, || GOOD);
        assert_eq!((stay.report(at(9), true).reached, stay.report(at(9), true).waited_ms), (Reached::Nothing, 9_000));
        stay.answered();
        assert_eq!((stay.report(at(9), true).reached, stay.report(at(9), true).cuts), (Reached::Answer, 0));

        let bad = || Carried { missing: 100, ..GOOD };
        // What it carried before the connection came is not looked at.
        stay.connection(at(2), true, bad);
        for second in 3..=12 {
            stay.connection(at(second), true, || GOOD);
        }
        stay.connection(at(17), true, bad);
        let report = stay.report(at(18), true);
        assert_eq!((report.reached, report.waited_ms, report.connected_s, report.poor_s, report.cuts), (Reached::Connected, 2_000, 15, 5, 0));

        // Nor is a night asleep a long call.
        let mut slept = stay.clone();
        slept.connection(at(40_000), true, bad);
        assert!(slept.report(at(40_000), true).connected_s < 60);

        // It goes: cut off for who hangs up on it, not for who was taken out of the call.
        stay.connection(at(20), false, || GOOD);
        assert_eq!([(21, true), (30, true), (30, false)].map(|(when, left)| stay.report(at(when), left).cuts), [0, 1, 0]);
        // And comes back.
        stay.connection(at(40), true, bad);
        let report = stay.report(at(41), false);
        assert_eq!((report.waited_ms, report.connected_s, report.poor_s, report.cuts), (2_000, 15, 5, 1));
    }

    #[test]
    fn a_device_that_worked_at_some_time_worked() {
        let mut stay = Stay::new(Instant::now());
        let said = |stay: &Stay| (stay.report(Instant::now(), true).microphone, stay.report(Instant::now(), true).speaker);
        assert_eq!(said(&stay), (Worked::No, Worked::No));
        stay.devices((false, Some(&DeviceTrouble::Denied)), (true, None));
        assert_eq!(said(&stay), (Worked::Denied, Worked::Yes));
        stay.devices((true, None), (false, Some(&DeviceTrouble::Missing)));
        assert_eq!(said(&stay), (Worked::Yes, Worked::Yes));
        stay.devices((false, Some(&DeviceTrouble::Denied)), (true, None));
        assert_eq!(said(&stay), (Worked::Yes, Worked::Yes));
    }
}
