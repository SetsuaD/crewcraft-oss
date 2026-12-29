//! T461: the camera in calls on a phone. The person is asked once in a call, for one thing at a time;
//! every call begins with the camera that faces them; they can change to the one on the other side; and a camera that
//! waits says why and shows nothing old meanwhile.
//! The phone and its cameras are made up; the front one is dark, the back one bright.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crewcraft::call_pictures::CallCamera;
use crewcraft::call_sound::{CallDesk, CallDevices, CallMicrophone, CallSound, CallSpeaker, Order, Report};
use crewcraft::phone_sound::{PhoneDevices, PhoneSound, Questions, Wanted};
use crewcraft_ui_model::{CallPicture, CallPicturesState, DeviceChoice, DeviceTrouble, SoundDevice, SoundDevices};
use crewcraft_video::Frame;

struct Now {
    allowed: bool,
    /// For each time the app wanted the camera, whether the person may be asked.
    asked: Vec<bool>,
    behind: bool,
    open: Vec<&'static str>,
}

#[derive(Clone)]
struct Phone(Arc<Mutex<Now>>);

impl Phone {
    fn new(allowed: bool) -> Self {
        Self(Arc::new(Mutex::new(Now { allowed, asked: Vec::new(), behind: false, open: Vec::new() })))
    }

    fn devices(&self) -> PhoneDevices {
        PhoneDevices::new(Arc::new(self.clone()), Arc::new(self.clone()))
    }
}

impl PhoneSound for Phone {
    fn in_call(&self, _: bool) {}

    fn may_listen(&self, _: bool) -> bool {
        false
    }

    fn may_see(&self, ask: bool) -> bool {
        let mut now = self.0.lock().unwrap();
        now.asked.push(ask);
        now.allowed
    }

    /// The person takes their time until they said yes.
    fn unanswered(&self, what: Wanted) -> bool {
        what == Wanted::Camera && !self.0.lock().unwrap().allowed
    }
}

struct Lens(Phone, &'static str);

impl Drop for Lens {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().open.retain(|id| *id != self.1);
    }
}

impl CallCamera for Lens {
    fn frame(&mut self) -> Option<Frame> {
        let mut i420 = vec![if self.away() { 200 } else { 60 }; 64 * 48];
        i420.resize(64 * 48 * 3 / 2, 128);
        Frame::new(64, 48, i420).filter(|_| self.waits().is_none())
    }

    fn lost(&self) -> bool {
        false
    }

    fn waits(&self) -> Option<DeviceTrouble> {
        self.0.0.lock().unwrap().behind.then(|| DeviceTrouble::Other("behind".into()))
    }

    fn away(&self) -> bool {
        self.1 == "back"
    }
}

impl CallDevices for Phone {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Ok(SoundDevices::default())
    }

    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }

    fn speaker(&self, _: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }

    fn camera(&self, id: Option<&str>) -> Result<Box<dyn CallCamera>, DeviceTrouble> {
        let id = if id == Some("back") { "back" } else { "front" };
        self.0.lock().unwrap().open.push(id);
        Ok(Box::new(Lens(self.clone(), id)))
    }

    fn other_camera(&self, away: bool) -> Option<SoundDevice> {
        let id = if away { "front" } else { "back" };
        Some(SoundDevice { id: id.into(), name: id.into() })
    }

    fn has_camera(&self) -> bool {
        true
    }
}

fn soon(what: &str, want: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !want() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn until(reports: &Receiver<Report>, what: &str, want: impl Fn(&CallPicturesState) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        match reports.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(Report::Pictures(state)) if want(&state) => return,
            Ok(_) => {}
            Err(_) => panic!("never: {what}"),
        }
    }
}

#[test]
fn the_person_is_asked_once_in_a_call() {
    let phone = Phone::new(false);
    let devices = phone.devices();
    assert!(devices.has_camera() && !devices.has_screens());
    devices.in_call(true);
    // The call tries again every few seconds.
    for _ in 0..2 {
        assert_eq!(devices.camera(None).err(), Some(DeviceTrouble::Asking));
    }
    phone.0.lock().unwrap().allowed = true;
    assert!(devices.camera(None).is_ok());
    assert_eq!(phone.0.lock().unwrap().asked, [true, false, false]);
    devices.in_call(false);
    devices.in_call(true);
    let _ = devices.camera(None);
    assert_eq!(phone.0.lock().unwrap().asked.last(), Some(&true), "never asked again");
}

#[test]
fn two_questions_come_one_after_the_other() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut questions = Questions::default();
    assert!(!questions.now("microphone", false, true, at(0)), "nobody wanted to know");
    assert!(!questions.unanswered("microphone", true, at(0)));
    assert!(questions.now("microphone", true, true, at(0)));
    // Not on the screen yet: asked all the same.
    assert!(questions.unanswered("microphone", true, at(1)));
    // The first one is not on the screen yet, and then it is; the devices are tried again meanwhile.
    assert!(!questions.now("camera", true, true, at(0)));
    assert!(!questions.now("camera", false, false, at(3)));
    // The person looks at one question, the other waits for its turn.
    assert!(questions.unanswered("microphone", false, at(5)) && questions.unanswered("camera", false, at(5)));
    // The first is answered.
    assert!(!questions.unanswered("microphone", true, at(6)) && questions.unanswered("camera", true, at(6)));
    assert!(!questions.now("microphone", false, true, at(6)), "asked twice");
    assert!(questions.now("camera", false, true, at(6)));
    assert!(!questions.now("camera", false, true, at(9)), "asked twice");
    assert!(!questions.unanswered("camera", true, at(9)));

    // One that waited when the call ended is not asked after it.
    assert!(!questions.now("camera", true, false, at(12)));
    questions.clear();
    assert!(!questions.now("camera", false, true, at(15)));
}

#[test]
fn the_camera_on_the_other_side_can_be_used() {
    let phone = Phone::new(true);
    // The last call ended with the back camera.
    let back = DeviceChoice { camera: Some(SoundDevice { id: "back".into(), name: "back".into() }), ..DeviceChoice::default() };
    let desk = Arc::new(CallDesk::new(Arc::new(phone.devices()), back));
    let (report, reports) = mpsc::channel();
    let call = CallSound::start(desk.clone(), false, move |what| drop(report.send(what))).unwrap();
    let stage = desk.stage();
    let own = || stage.pictures().get(&(None, CallPicture::Camera)).and_then(|picture| picture.image.rgba.first().copied());
    let sees = |id: &str| *phone.0.lock().unwrap().open == [id] && own().is_some_and(|red| (red > 128) == (id == "back"));

    call.order(Order::Camera(true));
    until(&reports, "the front one", |state| state.camera_on && state.other_camera && !state.camera_away);
    soon("the person's face", || sees("front"));
    call.order(Order::OtherCamera);
    until(&reports, "the back one", |state| state.other_camera && state.camera_away);
    soon("the other side, and only that", || sees("back"));

    // Another app is in front, and then this one again.
    phone.0.lock().unwrap().behind = true;
    until(&reports, "why there is no picture", |state| state.camera.is_some());
    soon("the old picture is gone", || own().is_none());
    phone.0.lock().unwrap().behind = false;
    until(&reports, "nothing wrong any more", |state| state.camera.is_none());
    soon("the same side again", || sees("back"));

    call.order(Order::OtherCamera);
    until(&reports, "the front one again", |state| state.other_camera && !state.camera_away);
    call.order(Order::Camera(false));
    until(&reports, "off", |state| !state.camera_on && !state.other_camera);
    drop(call);
    soon("closed", || phone.0.lock().unwrap().open.is_empty());
}
