//! Calls on a phone (task T455). A phone asks the person before an app may listen, and wants to know when an app is in a
//! call: only then does an iPhone open the microphone and keep the app running behind others.
//!
//! Owns: what the app asks of a phone ([`PhoneSound`]) and when ([`PhoneDevices`]): the phone is told before the first
//! device of a call opens and after the last one closed, and the person is asked at most once in a call. The devices
//! themselves are the ones `call_sound` opens everywhere.
//!
//! Called by: `app::Controller` (which makes the devices) and `call_sound` (which uses them). Implemented by: `ios`
//! (iPhone) and `crewcraft-android`.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crewcraft_ui_model::{DeviceTrouble, SoundDevices};

use crate::call_sound::{CallDevices, CallMicrophone, CallSpeaker};

/// The phone's side of a call's sound. Called from the threads of a call, never from the window's.
pub trait PhoneSound: Send + Sync {
    /// The app is in a call from now on, or no longer.
    fn in_call(&self, on: bool);
    /// Whether the person lets the app use the microphone. When they were never asked and `ask` is set, the phone asks
    /// them now; the answer is seen by a later call.
    fn may_listen(&self, ask: bool) -> bool;
}

#[derive(Default)]
struct Now {
    /// Calls that have sound: for a moment two, when one is left for another.
    calls: usize,
    asked: bool,
}

/// The phone's microphone and speaker.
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
}

impl CallDevices for PhoneDevices {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        self.devices.list()
    }

    fn microphone(&self, id: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        let ask = !std::mem::replace(&mut self.now().asked, true);
        if self.phone.may_listen(ask) { self.devices.microphone(id) } else { Err(DeviceTrouble::Denied) }
    }

    fn speaker(&self, id: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        self.devices.speaker(id)
    }

    /// The phone is told while the count is held, so that it hears of the changes in their order.
    fn in_call(&self, on: bool) {
        let mut now = self.now();
        if on {
            now.calls += 1;
            now.asked = false;
        } else {
            now.calls = now.calls.saturating_sub(1);
        }
        if now.calls == usize::from(on) {
            self.phone.in_call(on);
        }
    }

    /// A phone takes the headset that is connected, and lists parts nobody would choose among.
    fn chosen_here(&self) -> bool {
        false
    }
}
