//! Which microphone, speaker and camera this computer's calls use (tasks T452 and T462), kept between runs of the app: the file `sound.toml`
//! and whether a call that rings has a tone (T476) and the app any sound (T490),
//! in the app's data folder, its format, and `crewcraft sound`, which shows and changes it without the window.
//!
//! The file is this computer's and not the person's on every device, because devices are. It holds what the system calls
//! them, and nothing about anyone.

use std::fmt::Write as _;
use std::io::ErrorKind;
use std::path::Path;

use crewcraft_strict_toml as toml;
use crewcraft_ui_model::{DeviceChoice, DeviceTrouble, SoundDevice};

use crate::call_sound::CallDevices;

/// The file's name in the data folder.
pub const SOUND_FILE: &str = "sound.toml";
/// The largest file accepted.
const MAX_BYTES: usize = 8 * 1024;

/// The choice in `dir`: the system's devices without a file, else why the file is not used, in words for the person.
pub fn load(dir: &Path) -> Result<DeviceChoice, String> {
    let path = dir.join(SOUND_FILE);
    let unused = |why: String| format!("{SOUND_FILE} was not used, so calls use the system's microphone, speaker and camera: {why}");
    match std::fs::metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(DeviceChoice::default()),
        Ok(meta) if !meta.is_file() || meta.len() > MAX_BYTES as u64 => return Err(unused(format!("it is not a file of at most {MAX_BYTES} bytes"))),
        _ => {}
    }
    let text = std::fs::read_to_string(&path).map_err(|error| unused(error.to_string()))?;
    from_text(&text).map_err(|error| unused(error.to_string()))
}

pub fn save(dir: &Path, choice: &DeviceChoice) -> Result<(), String> {
    crate::unsent_file::replace(dir, SOUND_FILE, to_text(choice).as_bytes())
        .map_err(|error| format!("The devices you chose for calls hold until CrewCraft closes: they could not be saved ({error})."))
}

fn to_text(choice: &DeviceChoice) -> String {
    let mut text = "# The microphone, speaker and camera for calls on this computer. Without one, the system's is used.\n".to_owned();
    let quoted = |text: &str| text.replace(char::is_control, " ").replace('\\', "\\\\").replace('"', "\\\"");
    for (section, device) in [("microphone", &choice.microphone), ("speaker", &choice.speaker), ("camera", &choice.camera)] {
        if let Some(SoundDevice { id, name }) = device {
            let _ = write!(text, "\n[{section}]\nid = \"{}\"\nname = \"{}\"\n", quoted(id), quoted(name));
        }
    }
    // Only when it is off: an older version, which knows no tone, goes on reading the file of everyone else.
    if choice.no_tone {
        text.push_str("\n[tone]\nplay = \"never\"\n");
    }
    if choice.silent {
        text.push_str("\n[all]\nplay = \"never\"\n");
    }
    text
}

fn from_text(text: &str) -> Result<DeviceChoice, toml::Error> {
    let doc = toml::parse(text, MAX_BYTES)?;
    doc.check_sections(&["microphone", "speaker", "camera", "tone", "all"], &[])?;
    let device = |name: &str| -> Result<Option<SoundDevice>, toml::Error> {
        let Some(section) = doc.sections.get(name) else { return Ok(None) };
        section.check_keys(name, &["id", "name"])?;
        let id = section.req_str(name, "id")?.0.to_owned();
        let name = section.opt_str("name")?.map_or_else(|| id.clone(), |(name, _)| name.to_owned());
        Ok(Some(SoundDevice { id, name }))
    };
    let never = |name: &str| -> Result<bool, toml::Error> {
        let Some(section) = doc.sections.get(name) else { return Ok(false) };
        section.check_keys(name, &["play"])?;
        Ok(section.req_str(name, "play")?.0 == "never")
    };
    Ok(DeviceChoice {
        microphone: device("microphone")?,
        speaker: device("speaker")?,
        camera: device("camera")?,
        no_tone: never("tone")?,
        silent: never("all")?,
    })
}

/// What a person at the command line is told of a trouble.
pub(crate) fn told(trouble: DeviceTrouble) -> String {
    match trouble {
        DeviceTrouble::NoSoundSystem => "the sound of this computer cannot be reached".into(),
        DeviceTrouble::Missing | DeviceTrouble::Instead(_) => "there are no devices".into(),
        DeviceTrouble::Denied | DeviceTrouble::Asking => "the system does not let this program see its devices".into(),
        DeviceTrouble::Other(why) => why,
    }
}

fn sounds(choice: &DeviceChoice) -> String {
    let says = |off: bool| if off { "off" } else { "on" };
    format!("tone when someone calls: {}\nall sounds, except in a call: {}\n", says(choice.no_tone || choice.silent), says(choice.silent))
}

/// `crewcraft sound`: with a `change`, a kind ("microphone", "speaker" or "camera") and a number in its list or "system", choose
/// that one. Returns the lists with what is chosen, to print.
pub fn command(dir: &Path, devices: &dyn CallDevices, change: Option<(&str, &str)>) -> Result<String, String> {
    let mut choice = load(dir)?;
    if let Some((what @ ("tone" | "all"), which)) = change {
        let off = match which {
            "on" => false,
            "off" => true,
            _ => return Err("the sounds are on or off".into()),
        };
        *(if what == "tone" { &mut choice.no_tone } else { &mut choice.silent }) = off;
        save(dir, &choice)?;
        return Ok(sounds(&choice));
    }
    let found = devices.list().map_err(told)?;
    if let Some((kind, which)) = change {
        let (listed, chosen) = match kind {
            "microphone" => (&found.microphones, &mut choice.microphone),
            "speaker" => (&found.speakers, &mut choice.speaker),
            "camera" => (&found.cameras, &mut choice.camera),
            _ => return Err("choose a microphone, a speaker, a camera, the tone or all sounds".into()),
        };
        *chosen = match which {
            "system" => None,
            number => {
                let at = number.parse::<usize>().ok().and_then(|number| number.checked_sub(1));
                Some(at.and_then(|at| listed.get(at)).cloned().ok_or_else(|| format!("there is no {kind} {number}; `crewcraft sound` lists them"))?)
            }
        };
        save(dir, &choice)?;
    }
    let mut text = String::new();
    let kinds = [
        ("microphone", &found.microphones, &choice.microphone),
        ("speaker", &found.speakers, &choice.speaker),
        ("camera", &found.cameras, &choice.camera),
    ];
    for (kind, listed, chosen) in kinds {
        let mark = |on: bool| if on { '*' } else { ' ' };
        let _ = writeln!(text, "{kind}:\n{} system  what the system uses", mark(chosen.is_none()));
        for (at, device) in listed.iter().enumerate() {
            let on = chosen.as_ref().is_some_and(|chosen| chosen.id == device.id);
            let _ = writeln!(text, "{} {:<7} {}", mark(on), at + 1, crate::room_commands::printable(&device.name));
        }
        if let Some(away) = chosen.as_ref().filter(|chosen| !listed.iter().any(|device| device.id == chosen.id)) {
            let _ = writeln!(text, "* -       {} (not there now)", crate::room_commands::printable(&away.name));
        }
    }
    text.push_str(&sounds(&choice));
    Ok(text)
}
