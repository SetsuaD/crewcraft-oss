//! Calls on a phone (tasks T455 and T461). A phone asks the person before an app may listen, and wants to know when an
//! app is in a call: only then does an iPhone open the microphone and keep the app running behind others.
//!
//! Owns: what the app asks of a phone ([`PhoneSound`]) and when ([`PhoneDevices`]): the phone is told before the first
//! device of a call opens and after the last one closed, and the person is asked at most once in a call, for the
//! microphone and for the camera. The devices themselves are the ones `call_sound` opens everywhere.
//!
//! Called by: `app::Controller` (which makes the devices) and `call_sound` (which uses them). Implemented by: `ios`
//! (iPhone) and `crewcraft-android`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crewcraft_ui_model::{DeviceTrouble, SoundDevice, SoundDevices};

use crate::call_pictures::CallCamera;
use crate::call_sound::{CallDevices, CallMicrophone, CallSpeaker};

/// For the Android app, which alone knows these things.
pub use crewcraft_video::phone_turned;

/// Whether another app is in front of this one, as the phone said last.
static BEHIND: AtomicBool = AtomicBool::new(false);

/// Android: another app is in front from now on, or this one again. The camera of a call waits meanwhile, and a voice
/// message ends, because Android gives the microphone only to an app in front, or in a call.
pub fn app_behind(behind: bool) {
    BEHIND.store(behind, Ordering::Relaxed);
    crewcraft_video::app_behind(behind);
}

pub(crate) fn behind() -> bool {
    BEHIND.load(Ordering::Relaxed)
}

/// How long a phone needs at most to show a question after it was told to.
const SHOWS: Duration = Duration::from_secs(2);

/// The questions the person still has to be asked, for a phone that shows two at once on top of each other, or drops
/// the second. A device that was not allowed is tried again every few seconds, and the question comes with one of these.
#[derive(Debug, Default)]
pub struct Questions<Q> {
    waiting: Vec<Q>,
    asked: Option<(Q, Instant)>,
}

impl<Q: Copy + PartialEq> Questions<Q> {
    /// Whether to ask `what` now: it was not allowed yet, and is to be asked since a call with `ask`. `free`: no question
    /// is on the screen, as far as the phone can tell.
    pub fn now(&mut self, what: Q, ask: bool, free: bool, now: Instant) -> bool {
        if ask && !self.waiting.contains(&what) {
            self.waiting.push(what);
        } else if !self.waiting.contains(&what) {
            return false;
        }
        let shows = self.asked.is_some_and(|(_, asked)| now.saturating_duration_since(asked) < SHOWS);
        if shows || !free {
            return false;
        }
        self.waiting.retain(|waiting| *waiting != what);
        self.asked = Some((what, now));
        true
    }

    /// Whether the person still has to answer `what`: the question waits, was asked just now, or was the last one and is
    /// on the screen, which is not `free` then.
    pub fn unanswered(&self, what: Q, free: bool, now: Instant) -> bool {
        let shown = self.asked.is_some_and(|(last, asked)| last == what && (!free || now.saturating_duration_since(asked) < SHOWS));
        shown || self.waiting.contains(&what)
    }

    /// Nobody wants to know any more.
    pub fn clear(&mut self) {
        self.waiting.clear();
    }
}

/// What a phone asks the person about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    Microphone,
    Camera,
}

/// The phone's side of a call's sound. Called from the threads of a call, never from the window's.
pub trait PhoneSound: Send + Sync {
    /// The app is in a call from now on, or no longer.
    fn in_call(&self, on: bool);
    /// A voice message is recorded from now on, or no longer (task T567).
    fn recording(&self, on: bool) {
        self.in_call(on);
    }
    /// Whether the person lets the app use the microphone. When they were never asked and `ask` is set, the phone asks
    /// them now; the answer is seen by a later call.
    fn may_listen(&self, ask: bool) -> bool;
    /// The same for the camera. A phone whose camera asks by itself when it is opened says yes.
    fn may_see(&self, _ask: bool) -> bool {
        true
    }
    /// Whether the person still has to answer the phone's question for `_what`, which the app may not use yet.
    fn unanswered(&self, _what: Wanted) -> bool {
        false
    }
}

#[derive(Default)]
struct Now {
    /// Calls that have sound: for a moment two, when one is left for another.
    calls: usize,
    records: bool,
    asked: bool,
    asked_to_see: bool,
}

/// The phone's microphone, speaker and cameras.
pub struct PhoneDevices {
    phone: Arc<dyn PhoneSound>,
    devices: Arc<dyn CallDevices>,
    now: Mutex<Now>,
}

impl PhoneDevices {
    pub fn new(phone: Arc<dyn PhoneSound>, devices: Arc<dyn CallDevices>) -> Self {
        Self { phone, devices, now: Mutex::default() }
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn not_allowed(&self, what: Wanted) -> DeviceTrouble {
        if self.phone.unanswered(what) { DeviceTrouble::Asking } else { DeviceTrouble::Denied }
    }
}

impl CallDevices for PhoneDevices {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        self.devices.list()
    }

    fn microphone(&self, id: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        let ask = !std::mem::replace(&mut self.now().asked, true);
        if self.phone.may_listen(ask) { self.devices.microphone(id) } else { Err(self.not_allowed(Wanted::Microphone)) }
    }

    fn speaker(&self, id: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        self.devices.speaker(id)
    }

    fn camera(&self, id: Option<&str>) -> Result<Box<dyn CallCamera>, DeviceTrouble> {
        let ask = !std::mem::replace(&mut self.now().asked_to_see, true);
        if self.phone.may_see(ask) { self.devices.camera(id) } else { Err(self.not_allowed(Wanted::Camera)) }
    }

    fn other_camera(&self, away: bool) -> Option<SoundDevice> {
        self.devices.other_camera(away)
    }

    fn has_camera(&self) -> bool {
        self.devices.has_camera()
    }

    /// The phone is told while the count is held, so that it hears of the changes in their order.
    fn in_call(&self, on: bool) {
        let mut now = self.now();
        if on {
            now.calls += 1;
            (now.asked, now.asked_to_see) = (false, false);
        } else {
            now.calls = now.calls.saturating_sub(1);
        }
        if now.calls == usize::from(on) {
            self.phone.in_call(on);
        }
    }

    /// During a call the phone knows all it needs already.
    fn recording(&self, on: bool) {
        let mut now = self.now();
        if on {
            now.asked = false;
        }
        if std::mem::replace(&mut now.records, on) != on && now.calls == 0 {
            self.phone.recording(on);
        }
    }

    /// A phone takes the headset that is connected, and lists parts nobody would choose among.
    fn chosen_here(&self) -> bool {
        false
    }
}
