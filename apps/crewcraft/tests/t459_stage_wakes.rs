//! T459: a picture that comes or goes in a call has the window drawn again, also after the devices were changed.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crewcraft::app::Controller;
use crewcraft::call_sound::{CallDevices, CallMicrophone, CallSpeaker};
use crewcraft::key_vault::MemoryVault;
use crewcraft::worker::WorkerConfig;
use crewcraft_ui_model::{CallPicture, DeviceTrouble, PictureImage, SoundDevices};

struct Nothing;

impl CallDevices for Nothing {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }

    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }

    fn speaker(&self, _: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }
}

#[test]
fn a_new_picture_has_the_window_drawn() {
    let woken = Arc::new(AtomicUsize::new(0));
    let wake = woken.clone();
    let join = Box::new(|_: &str| Err("no server here".to_owned()));
    let wake = Arc::new(move || {
        wake.fetch_add(1, Ordering::SeqCst);
    });
    let mut app = Controller::start_as(None, None, MemoryVault::new().opener(), join, wake, WorkerConfig::default()).0;
    for change in [false, true] {
        if change {
            app.set_call_devices(Arc::new(Nothing));
        }
        let (stage, _) = app.call_stage();
        let call = stage.begin();
        let before = woken.load(Ordering::SeqCst);
        call.put((None, CallPicture::Camera), PictureImage { width: 2, height: 2, rgba: vec![255; 16] });
        assert!(woken.load(Ordering::SeqCst) > before);
    }
    assert!(!app.call_stage().1, "these devices have no camera");
}
