//! T462: choosing the camera for calls. A camera that is on changes to the chosen one at once; while the chosen one is
//! away the system's shows in its place, and is said to; the choice is kept in `sound.toml`, also beside one made before
//! there were cameras in it, and can be made at the command line.
//! The cameras here are made up, each showing one shade; which ones are held open, and what the person sees of
//! themselves, is what counts.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crewcraft::call_pictures::CallCamera;
use crewcraft::call_sound::{CallDesk, CallDevices, CallMicrophone, CallSound, CallSpeaker, Order, Report};
use crewcraft::sound_file::{SOUND_FILE, command, load, save};
use crewcraft_ui_model::{CallPicture, CallPicturesState, DeviceChoice, DeviceTrouble, SoundDevice, SoundDevices};
use crewcraft_video::Frame;

/// The cameras that are there; the first is the system's. `open` has the ids that are open now.
struct Desk {
    there: Mutex<Vec<SoundDevice>>,
    open: Arc<Mutex<Vec<String>>>,
}

struct Lens {
    id: String,
    open: Arc<Mutex<Vec<String>>>,
}

impl Drop for Lens {
    fn drop(&mut self) {
        self.open.lock().unwrap().retain(|id| *id != self.id);
    }
}

/// How bright the picture of a camera is.
fn shade(id: &str) -> u8 {
    if id == "lid" { 60 } else { 200 }
}

impl CallCamera for Lens {
    fn frame(&mut self) -> Option<Frame> {
        let mut i420 = vec![shade(&self.id); 64 * 48];
        i420.resize(64 * 48 * 3 / 2, 128);
        Frame::new(64, 48, i420)
    }

    fn lost(&self) -> bool {
        false
    }
}

impl CallDevices for Desk {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Ok(SoundDevices { cameras: self.there.lock().unwrap().clone(), ..SoundDevices::default() })
    }

    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }

    fn speaker(&self, _: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }

    fn camera(&self, id: Option<&str>) -> Result<Box<dyn CallCamera>, DeviceTrouble> {
        let there = self.there.lock().unwrap();
        let found = there.iter().find(|camera| id.is_none_or(|id| camera.id == id)).ok_or(DeviceTrouble::Missing)?;
        self.open.lock().unwrap().push(found.id.clone());
        Ok(Box::new(Lens { id: found.id.clone(), open: self.open.clone() }))
    }
}

fn device(id: &str, name: &str) -> SoundDevice {
    SoundDevice { id: id.into(), name: name.into() }
}

fn desk_camera() -> DeviceChoice {
    DeviceChoice { camera: Some(device("desk", "Desk camera")), ..DeviceChoice::default() }
}

fn cameras() -> Arc<Desk> {
    Arc::new(Desk { there: Mutex::new(vec![device("lid", "Built-in"), device("desk", "Desk camera")]), open: Arc::default() })
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("crewcraft-t462-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn soon(what: &str, want: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !want() {
        assert!(Instant::now() < end, "never: {what}");
        thread::sleep(Duration::from_millis(5));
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
fn a_camera_that_is_on_follows_the_choice() {
    let devices = cameras();
    let desk = Arc::new(CallDesk::new(devices.clone(), DeviceChoice::default()));
    let (report, reports) = mpsc::channel();
    let call = CallSound::start(desk.clone(), false, move |what| drop(report.send(what))).unwrap();
    call.order(Order::Camera(true));
    let stage = desk.stage();
    let sees = |id: &str| {
        let only = *devices.open.lock().unwrap() == [id];
        let own = stage.pictures().get(&(None, CallPicture::Camera)).and_then(|picture| picture.image.rgba.first().copied());
        only && own.is_some_and(|red| red.abs_diff(shade(id)) < 30)
    };
    soon("the system's", || sees("lid"));
    desk.choose(desk_camera());
    soon("the chosen one, and no other", || sees("desk"));

    // Chosen and not there: the system's in its place, said by name, until it is there.
    desk.choose(DeviceChoice::default());
    soon("the system's again", || sees("lid"));
    let gone = devices.there.lock().unwrap().pop().unwrap();
    desk.choose(desk_camera());
    until(&reports, "the system's in its place", |state| state.camera == Some(DeviceTrouble::Instead("Desk camera".into())));
    soon("the system's picture", || sees("lid"));
    devices.there.lock().unwrap().push(gone);
    until(&reports, "nothing wrong any more", |state| state.camera_on && state.camera.is_none());
    soon("the chosen one again", || sees("desk"));
    drop(call);
    soon("closed", || devices.open.lock().unwrap().is_empty());
}

#[test]
fn the_choice_is_kept_beside_the_others() {
    let dir = Scratch::new("file");
    // As it was written before there were cameras in it.
    std::fs::write(dir.0.join(SOUND_FILE), "[speaker]\nid = \"ears\"\nname = \"Headphones\"\n").unwrap();
    let speaker = load(&dir.0).unwrap();
    assert!(speaker.speaker.is_some() && speaker.camera.is_none());

    let devices = cameras();
    let listed = command(&dir.0, devices.as_ref(), None).unwrap();
    assert!(listed.contains("camera:\n* system") && listed.contains("2       Desk camera"), "{listed}");
    assert!(command(&dir.0, devices.as_ref(), Some(("camera", "2"))).unwrap().contains("* 2       Desk camera"));
    let both = DeviceChoice { speaker: speaker.speaker.clone(), ..desk_camera() };
    assert_eq!(load(&dir.0), Ok(both));
    assert!(command(&dir.0, devices.as_ref(), Some(("camera", "3"))).is_err());
    command(&dir.0, devices.as_ref(), Some(("camera", "system"))).unwrap();
    assert_eq!(load(&dir.0), Ok(speaker));
    save(&dir.0, &desk_camera()).unwrap();
    assert_eq!(load(&dir.0), Ok(desk_camera()));
}
