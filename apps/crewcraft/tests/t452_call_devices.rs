//! T452: choosing the microphone and speaker for calls. A running call follows the choice at once, uses the system's while
//! the chosen one is away and goes back to it; the choice is kept in `sound.toml` and can be made at the command line.
//! The devices here are made up; which ones a call opened, and holds open, is what counts.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crewcraft::app::Controller;
use crewcraft::call_sound::{CallDesk, CallDevices, CallMicrophone, CallSound, CallSpeaker, Report};
use crewcraft::key_vault::MemoryVault;
use crewcraft::sound_file::{SOUND_FILE, command, load, save};
use crewcraft::worker::WorkerConfig;
use crewcraft_desktop_ui::{Action, Update};
use crewcraft_ui_model::{CallSoundState, DeviceChoice, DeviceTrouble, SoundDevice, SoundDevices};

/// Devices by id; the first of each kind is the system's. `open` has the ids that are open now.
struct Desk {
    there: Mutex<SoundDevices>,
    open: Arc<Mutex<Vec<String>>>,
    opened: Mutex<Vec<String>>,
}

struct Open(String, Arc<Mutex<Vec<String>>>);

impl Drop for Open {
    fn drop(&mut self) {
        let mut open = self.1.lock().unwrap();
        let at = open.iter().position(|id| *id == self.0).unwrap();
        open.remove(at);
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

impl Desk {
    fn new() -> Arc<Self> {
        let there = SoundDevices {
            microphones: vec![device("mic", "Built-in"), device(HEADSET, "Blue \"Headset\"")],
            speakers: vec![device("box", "Built-in"), device("ears", "Headphones")],
            cameras: Vec::new(),
        };
        Arc::new(Self { there: Mutex::new(there), open: Arc::default(), opened: Mutex::default() })
    }

    fn open(&self, there: Vec<SoundDevice>, id: Option<&str>) -> Result<Box<Open>, DeviceTrouble> {
        let device = there.into_iter().find(|device| id.is_none_or(|id| device.id == id)).ok_or(DeviceTrouble::Missing)?;
        self.open.lock().unwrap().push(device.id.clone());
        self.opened.lock().unwrap().push(device.id.clone());
        Ok(Box::new(Open(device.id, self.open.clone())))
    }

    fn holds(&self, want: [&str; 2]) -> bool {
        let mut open = self.open.lock().unwrap().clone();
        open.sort();
        open == want
    }
}

impl CallDevices for Desk {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Ok(self.there.lock().unwrap().clone())
    }

    fn microphone(&self, id: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        let there = self.there.lock().unwrap().microphones.clone();
        Ok(self.open(there, id)?)
    }

    fn speaker(&self, id: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        let there = self.there.lock().unwrap().speakers.clone();
        Ok(self.open(there, id)?)
    }
}

/// An id as Windows writes them.
const HEADSET: &str = r"{0.0.1.00000000}.{headset}\2";

fn device(id: &str, name: &str) -> SoundDevice {
    SoundDevice { id: id.into(), name: name.into() }
}

fn headset() -> DeviceChoice {
    DeviceChoice { microphone: Some(device(HEADSET, "Blue \"Headset\"")), ..DeviceChoice::default() }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("crewcraft-t452-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn until(reports: &Receiver<Report>, what: &str, want: impl Fn(&CallSoundState) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        match reports.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(Report::State(state)) if want(&state) => return,
            Ok(_) => {}
            Err(_) => panic!("never: {what}"),
        }
    }
}

fn soon(what: &str, want: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !want() {
        assert!(Instant::now() < end, "never: {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_running_call_follows_the_choice() {
    let devices = Desk::new();
    let desk = Arc::new(CallDesk::new(devices.clone(), DeviceChoice::default()));
    let (report, reports) = mpsc::channel();
    let call = CallSound::start(desk.clone(), false, move |what| drop(report.send(what))).unwrap();
    soon("the system's", || devices.holds(["box", "mic"]));

    desk.choose(headset());
    soon("the headset", || devices.holds(["box", HEADSET]));
    assert_eq!(devices.opened.lock().unwrap().iter().filter(|id| *id == "box").count(), 1, "the speaker was left alone");

    // Chosen and not there: the system's in its place, said by name, until it is there.
    let gone = devices.there.lock().unwrap().speakers.pop().unwrap();
    desk.choose(DeviceChoice { speaker: Some(gone.clone()), ..headset() });
    until(&reports, "the system's speaker in its place", |state| state.speaker == Some(DeviceTrouble::Instead("Headphones".into())));
    assert!(devices.holds(["box", HEADSET]));
    // Looking for the chosen one again leaves the other alone.
    let opened = devices.opened.lock().unwrap().len();
    thread::sleep(Duration::from_secs(4));
    assert_eq!(devices.opened.lock().unwrap().len(), opened);
    devices.there.lock().unwrap().speakers.push(gone);
    until(&reports, "the headphones again", |state| state.speaker.is_none());
    soon("only those", || devices.holds(["ears", HEADSET]));

    desk.choose(DeviceChoice::default());
    soon("the system's again", || devices.holds(["box", "mic"]));
    drop(call);
    soon("all closed", || devices.open.lock().unwrap().is_empty());
}

#[test]
fn the_choice_is_kept() {
    let dir = Scratch::new("file");
    assert_eq!(load(&dir.0), Ok(DeviceChoice::default()));
    save(&dir.0, &headset()).unwrap();
    assert_eq!(load(&dir.0), Ok(headset()));

    // The app starts with it, finds the devices, and keeps what is chosen in the window.
    let start = || {
        let join = Box::new(|_: &str| Err("no server here".to_owned()));
        Controller::start_as(None, Some(dir.0.clone()), MemoryVault::new().opener(), join, Arc::new(|| {}), WorkerConfig::default()).0
    };
    let mut app = start();
    assert_eq!(app.sound_choice(), Some(headset()));
    app.set_call_devices(Desk::new());
    assert!(app.act(Action::FindSoundDevices).is_empty());
    let mut found = Vec::new();
    let end = Instant::now() + Duration::from_secs(20);
    while found.is_empty() && Instant::now() < end {
        found = app.poll().into_iter().filter(|update| matches!(update, Update::SoundDevices(Ok(devices)) if devices.speakers.len() == 2)).collect();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(found.len(), 1);
    let both = DeviceChoice { speaker: Some(device("ears", "Headphones")), ..headset() };
    assert!(app.act(Action::UseSoundDevices(both.clone())).is_empty());
    assert_eq!((app.sound_choice(), start().sound_choice()), (Some(both.clone()), Some(both)));

    // A damaged file is said and not used, and choosing again mends it.
    std::fs::write(dir.0.join(SOUND_FILE), "[microphone]\nname = \"no id\"\n").unwrap();
    assert!(load(&dir.0).unwrap_err().contains("so calls use the system's"));
    save(&dir.0, &DeviceChoice::default()).unwrap();
    assert_eq!(load(&dir.0), Ok(DeviceChoice::default()));
}

#[test]
fn the_command_line_chooses_too() {
    let dir = Scratch::new("cli");
    let devices = Desk::new();
    let listed = command(&dir.0, devices.as_ref(), None).unwrap();
    assert!(listed.contains("* system") && listed.contains("2       Blue \"Headset\"") && !listed.contains("* 2"));
    assert!(!dir.0.join(SOUND_FILE).exists(), "looking changes nothing");
    assert!(command(&dir.0, devices.as_ref(), Some(("microphone", "2"))).unwrap().contains("* 2       Blue"));
    assert_eq!(load(&dir.0), Ok(headset()));
    for (kind, which) in [("microphone", "3"), ("microphone", "0"), ("camera", "1"), ("speaker", "ears")] {
        assert!(command(&dir.0, devices.as_ref(), Some((kind, which))).is_err());
    }
    assert_eq!(load(&dir.0), Ok(headset()));
    devices.there.lock().unwrap().microphones.pop();
    assert!(command(&dir.0, devices.as_ref(), None).unwrap().contains("(not there now)"));
    command(&dir.0, devices.as_ref(), Some(("microphone", "system"))).unwrap();
    assert_eq!(load(&dir.0), Ok(DeviceChoice::default()));
}
