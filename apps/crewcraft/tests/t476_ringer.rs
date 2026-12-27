//! T476: the tone of a call that rings. It is made here, plays on the speaker chosen for calls until the call no longer
//! rings, and can be turned off, also at the command line. The speaker is the test's.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crewcraft::app::Controller;
use crewcraft::call_sound::{CallDevices, CallMicrophone, CallSpeaker};
use crewcraft::ringer::frame;
use crewcraft::sound_file::{command, load, save};
use crewcraft::worker::WorkerConfig;
use crewcraft_desktop_ui::Update;
use crewcraft_ui_model::{DeviceChoice, DeviceTrouble, SoundDevice, SoundDevices};

/// Speakers by id: which were opened, how many are open, and the frames that were played.
#[derive(Default)]
struct Desk {
    there: Vec<&'static str>,
    opened: Mutex<Vec<String>>,
    open: Arc<AtomicUsize>,
    played: Arc<AtomicUsize>,
}

struct Open(Arc<AtomicUsize>, Arc<AtomicUsize>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl CallSpeaker for Open {
    fn wants(&self) -> bool {
        self.1.load(Ordering::SeqCst) < 40
    }

    fn play(&mut self, _: &[f32]) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }

    fn lost(&self) -> bool {
        false
    }
}

impl CallDevices for Desk {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Err(DeviceTrouble::NoSoundSystem)
    }

    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }

    fn speaker(&self, id: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        let found = self.there.iter().find(|there| id.is_none_or(|id| **there == id)).ok_or(DeviceTrouble::Missing)?;
        self.opened.lock().unwrap().push((*found).to_owned());
        self.open.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Open(self.open.clone(), self.played.clone())))
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t476-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn speaker(id: &str) -> DeviceChoice {
    DeviceChoice { speaker: Some(SoundDevice { id: id.into(), name: id.into() }), ..DeviceChoice::default() }
}

/// An app whose calls use `there`, with `choice` made before.
fn app(dir: &Scratch, choice: &DeviceChoice, there: &[&'static str]) -> (Controller, Arc<Desk>) {
    save(&dir.0, choice).unwrap();
    let join = Box::new(|_: &str| Err("this test joins nothing".to_owned()));
    let (mut app, _) = Controller::start(Some(dir.0.clone()), join, Arc::new(|| {}), WorkerConfig::default());
    let desk = Arc::new(Desk { there: there.to_vec(), ..Desk::default() });
    app.set_call_devices(desk.clone());
    (app, desk)
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_tone_is_heard_and_has_no_clicks() {
    let sound: Vec<f32> = (0..400).flat_map(frame).collect();
    assert!(sound.iter().all(|level| level.abs() < 0.6), "never near the loudest a speaker plays");
    let steps = sound.windows(2).map(|pair| (pair[1] - pair[0]).abs()).fold(0.0, f32::max);
    assert!(steps < 0.08, "a jump is heard as a click: {steps}");
    // Bells, then a pause, then the same again.
    let loud = |from: usize| sound[from..from + 4_800].iter().fold(0.0_f32, |most, level| most.max(level.abs()));
    assert!(loud(0) > 20.0 * loud(120_000) && loud(144_000) > 20.0 * loud(120_000));
}

#[test]
fn it_plays_on_the_chosen_speaker_until_the_call_does_not_ring() {
    let dir = Scratch::new("chosen");
    let (mut app, desk) = app(&dir, &speaker("headphones"), &["box", "headphones"]);
    app.ring(None);
    app.ring(Some(7));
    app.ring(Some(7));
    until("the tone", || desk.played.load(Ordering::SeqCst) == 40);
    assert_eq!(*desk.opened.lock().unwrap(), ["headphones"], "asked for in each frame of the window, and started once");
    app.ring(None);
    until("silence", || desk.open.load(Ordering::SeqCst) == 0);
}

#[test]
fn without_the_chosen_speaker_the_system_s_plays_and_without_any_the_person_is_told_once() {
    let dir = Scratch::new("away");
    let (mut away, desk) = app(&dir, &speaker("headphones"), &["box"]);
    away.ring(Some(7));
    until("the tone", || desk.played.load(Ordering::SeqCst) > 0);
    assert_eq!(*desk.opened.lock().unwrap(), ["box"]);

    let (mut none, _) = app(&dir, &DeviceChoice::default(), &[]);
    let mut said = Vec::new();
    for call in [7, 8] {
        none.ring(Some(call));
        let end = Instant::now() + Duration::from_millis(300);
        while Instant::now() < end {
            said.extend(none.poll().into_iter().filter(|update| matches!(update, Update::Failed(why) if why.contains("tone"))));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert_eq!(said.len(), 1);
}

#[test]
fn the_command_line_turns_it_off_and_on() {
    let dir = Scratch::new("cli");
    let desk = Desk::default();
    let set = |which: &str| command(&dir.0, &desk, Some(("tone", which)));
    // Also on a computer whose devices cannot be listed.
    assert!(set("off").unwrap().contains("off"));
    assert!(set("softer").is_err());
    let off = DeviceChoice { no_tone: true, ..DeviceChoice::default() };
    assert_eq!(load(&dir.0), Ok(off));
    assert!(set("on").unwrap().contains("on"));
    assert_eq!(load(&dir.0), Ok(DeviceChoice::default()));
}
