//! T567: on a phone, a voice message ends when another app comes to the front, and what was said is kept. In a program of its
//! own, because the phone says it to the whole app.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::{Arc, mpsc};
use std::time::Duration;

use crewcraft::call_sound::{CallDevices, CallMicrophone, CallSpeaker};
use crewcraft::phone_sound::app_behind;
use crewcraft::voice_clip::{Recorder, Recording};
use crewcraft_audio::FRAME_SAMPLES;
use crewcraft_ui_model::{DeviceTrouble, SoundDevices};

/// Whoever listens hears somebody speak without end.
struct Speaks;

impl CallMicrophone for Speaks {
    fn frame(&mut self) -> Option<Vec<f32>> {
        std::thread::sleep(Duration::from_millis(1));
        Some(vec![0.2; FRAME_SAMPLES])
    }

    fn lost(&self) -> bool {
        false
    }
}

impl CallDevices for Speaks {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Err(DeviceTrouble::NoSoundSystem)
    }

    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        Ok(Box::new(Self))
    }

    fn speaker(&self, _: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }
}

#[test]
fn another_app_in_front_ends_the_recording() {
    let (tell, told) = mpsc::channel();
    let _recorder = Recorder::start(Arc::new(Speaks), None, move |news| {
        let _ = tell.send(news);
    });
    let next = || told.recv_timeout(Duration::from_secs(20)).unwrap();
    while !matches!(next(), Recording::Going(1)) {}
    app_behind(true);
    let recorded = loop {
        if let Recording::Over(over) = next() {
            break over.unwrap();
        }
    };
    assert!(recorded.length >= Duration::from_secs(1) && recorded.length < Duration::from_secs(300), "{:?}", recorded.length);
    assert_eq!(recorded.note, Some("The recording stopped when you left the app."));
}
