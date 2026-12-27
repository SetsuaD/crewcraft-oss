//! Acceptance test for T455: calls on a phone. The phone is told when the app is in a call, before its devices open and
//! after they closed, and the person is asked for the microphone once in a call.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crewcraft::call_sound::{CallDesk, CallDevices, CallMicrophone, CallSound, CallSpeaker};
use crewcraft::phone_sound::{PhoneDevices, PhoneSound, Wanted};
use crewcraft_ui_model::{DeviceChoice, DeviceTrouble, SoundDevices};

/// What happened, in order.
type Log = Arc<Mutex<Vec<&'static str>>>;

#[derive(Clone, Default)]
struct Phone {
    log: Log,
    allowed: Arc<AtomicBool>,
    asking: Arc<AtomicBool>,
}

impl Phone {
    fn say(&self, what: &'static str) {
        self.log.lock().unwrap().push(what);
    }

    fn said(&self) -> Vec<&'static str> {
        self.log.lock().unwrap().clone()
    }

    fn wait_for(&self, what: &'static str) {
        let end = Instant::now() + Duration::from_secs(20);
        while !self.said().contains(&what) {
            assert!(Instant::now() < end, "never: {what}, only {:?}", self.said());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl PhoneSound for Phone {
    fn in_call(&self, on: bool) {
        self.say(if on { "call" } else { "no call" });
    }

    fn may_listen(&self, ask: bool) -> bool {
        let allowed = self.allowed.load(Ordering::SeqCst);
        if ask && !allowed {
            self.say("ask");
        }
        allowed
    }

    fn unanswered(&self, what: Wanted) -> bool {
        what == Wanted::Microphone && self.asking.load(Ordering::SeqCst)
    }
}

struct Open(Phone, &'static str);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.say(self.1);
    }
}

impl CallMicrophone for Open {
    fn frame(&mut self) -> Option<Vec<f32>> {
        None
    }

    fn lost(&self) -> bool {
        false
    }
}

impl CallSpeaker for Open {
    fn wants(&self) -> bool {
        false
    }

    fn play(&mut self, _: &[f32]) {}

    fn lost(&self) -> bool {
        false
    }
}

struct Devices(Phone);

impl CallDevices for Devices {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Ok(SoundDevices::default())
    }

    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        self.0.say("microphone");
        Ok(Box::new(Open(self.0.clone(), "microphone closed")))
    }

    fn speaker(&self, _: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        self.0.say("speaker");
        Ok(Box::new(Open(self.0.clone(), "speaker closed")))
    }
}

fn devices(phone: &Phone) -> PhoneDevices {
    PhoneDevices::new(Arc::new(phone.clone()), Arc::new(Devices(phone.clone())))
}

#[test]
fn the_phone_knows_of_the_call_while_its_devices_are_open() {
    let phone = Phone::default();
    phone.allowed.store(true, Ordering::SeqCst);
    let desk = Arc::new(CallDesk::new(Arc::new(devices(&phone)), DeviceChoice::default()));
    let call = CallSound::start(desk, false, |_| {}).unwrap();
    phone.wait_for("microphone");
    phone.wait_for("speaker");
    // Opened, but the call may not have taken them yet: one it never took closes on its own.
    std::thread::sleep(Duration::from_millis(200));
    drop(call);
    phone.wait_for("no call");
    let said = phone.said();
    assert_eq!((said.first(), said.last()), (Some(&"call"), Some(&"no call")), "{said:?}");
    assert_eq!(said.iter().filter(|what| what.ends_with("closed")).count(), 2, "{said:?}");
}

#[test]
fn the_person_is_asked_once_in_a_call() {
    let phone = Phone::default();
    let devices = devices(&phone);
    devices.in_call(true);
    // The call tries again every few seconds.
    for _ in 0..3 {
        assert_eq!(devices.microphone(None).err(), Some(DeviceTrouble::Denied));
    }
    assert_eq!(phone.said(), ["call", "ask"], "asked again and again, or listened to without a yes");
    // Until they answered, nobody says that they refused.
    phone.asking.store(true, Ordering::SeqCst);
    assert_eq!(devices.microphone(None).err(), Some(DeviceTrouble::Asking));
    phone.asking.store(false, Ordering::SeqCst);
    assert_eq!(devices.microphone(None).err(), Some(DeviceTrouble::Denied));
    // They hear the others meanwhile.
    assert!(devices.speaker(None).is_ok());

    // The yes counts in the same call.
    phone.allowed.store(true, Ordering::SeqCst);
    assert!(devices.microphone(None).is_ok());
    devices.in_call(false);

    // Somebody who said no is asked again in the next call; the phone itself knows when not to.
    phone.allowed.store(false, Ordering::SeqCst);
    devices.in_call(true);
    let _ = devices.microphone(None);
    assert_eq!(phone.said().iter().filter(|what| **what == "ask").count(), 2);
}

#[test]
fn leaving_one_call_for_another_keeps_the_phone_in_a_call() {
    let phone = Phone::default();
    let devices = devices(&phone);
    devices.in_call(true);
    // The next call may start before the last one is over.
    devices.in_call(true);
    devices.in_call(false);
    assert_eq!(phone.said(), ["call"]);
    devices.in_call(false);
    assert_eq!(phone.said(), ["call", "no call"]);
}

#[test]
fn a_phone_chooses_the_devices_itself() {
    let phone = Phone::default();
    assert!(!devices(&phone).chosen_here());
    assert!(Devices(phone).chosen_here());
}
