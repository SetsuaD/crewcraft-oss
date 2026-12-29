//! T490: muted sounds are kept for the next start, and the command line mutes them too.
#![allow(clippy::unwrap_used)]

use crewcraft::call_sound::{CallDevices, CallMicrophone, CallSpeaker};
use crewcraft::sound_file::{command, load};
use crewcraft_ui_model::{DeviceChoice, DeviceTrouble, SoundDevices};

/// A computer whose devices cannot be reached: the sounds are muted there too.
struct NoDevices;

impl CallDevices for NoDevices {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Err(DeviceTrouble::NoSoundSystem)
    }

    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }

    fn speaker(&self, _: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }
}

#[test]
fn the_command_line_mutes_all_sounds_and_leaves_the_tone_as_it_was() {
    let dir = std::env::temp_dir().join(format!("crewcraft-t490-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let set = |what: &str, which: &str| command(&dir, &NoDevices, Some((what, which)));
    assert_eq!(set("all", "off").unwrap(), "tone when someone calls: off\nall sounds, except in a call: off\n");
    assert_eq!(load(&dir), Ok(DeviceChoice { silent: true, ..DeviceChoice::default() }));
    set("tone", "off").unwrap();
    assert_eq!(load(&dir), Ok(DeviceChoice { silent: true, no_tone: true, ..DeviceChoice::default() }));
    assert_eq!(set("all", "on").unwrap(), "tone when someone calls: off\nall sounds, except in a call: on\n");
    assert_eq!(load(&dir), Ok(DeviceChoice { no_tone: true, ..DeviceChoice::default() }));
    assert!(set("all", "quieter").is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}
