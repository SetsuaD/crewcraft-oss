//! Which microphone and speaker this computer's calls use (task T452), kept between runs of the app: the file `sound.toml`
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
    let unused = |why: String| format!("{SOUND_FILE} was not used, so calls use the system's microphone and speaker: {why}");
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
        .map_err(|error| format!("The microphone and speaker you chose hold until CrewCraft closes: they could not be saved ({error})."))
}

fn to_text(choice: &DeviceChoice) -> String {
    let mut text = "# The microphone and speaker for calls on this computer. Without one, the system's is used.\n".to_owned();
    let quoted = |text: &str| text.replace(char::is_control, " ").replace('\\', "\\\\").replace('"', "\\\"");
    for (section, device) in [("microphone", &choice.microphone), ("speaker", &choice.speaker)] {
        if let Some(SoundDevice { id, name }) = device {
            let _ = write!(text, "\n[{section}]\nid = \"{}\"\nname = \"{}\"\n", quoted(id), quoted(name));
        }
    }
    text
}

fn from_text(text: &str) -> Result<DeviceChoice, toml::Error> {
    let doc = toml::parse(text, MAX_BYTES)?;
    doc.check_sections(&["microphone", "speaker"], &[])?;
    let device = |name: &str| -> Result<Option<SoundDevice>, toml::Error> {
        let Some(section) = doc.sections.get(name) else { return Ok(None) };
        section.check_keys(name, &["id", "name"])?;
        let id = section.req_str(name, "id")?.0.to_owned();
        let name = section.opt_str("name")?.map_or_else(|| id.clone(), |(name, _)| name.to_owned());
        Ok(Some(SoundDevice { id, name }))
    };
    Ok(DeviceChoice { microphone: device("microphone")?, speaker: device("speaker")? })
}

/// What a person at the command line is told of a trouble.
fn told(trouble: DeviceTrouble) -> String {
    match trouble {
        DeviceTrouble::NoSoundSystem => "the sound of this computer cannot be reached".into(),
        DeviceTrouble::Missing | DeviceTrouble::Instead(_) => "there are no devices".into(),
        DeviceTrouble::Denied => "the system does not let this program see its devices".into(),
        DeviceTrouble::Other(why) => why,
    }
}

/// `crewcraft sound`: with a `change`, a kind ("microphone" or "speaker") and a number in its list or "system", choose
/// that one. Returns the lists with what is chosen, to print.
pub fn command(dir: &Path, devices: &dyn CallDevices, change: Option<(&str, &str)>) -> Result<String, String> {
    let mut choice = load(dir)?;
    let found = devices.list().map_err(told)?;
    if let Some((kind, which)) = change {
        let (listed, chosen) = match kind {
            "microphone" => (&found.microphones, &mut choice.microphone),
            "speaker" => (&found.speakers, &mut choice.speaker),
            _ => return Err("choose a microphone or a speaker".into()),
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
    for (kind, listed, chosen) in [("microphone", &found.microphones, &choice.microphone), ("speaker", &found.speakers, &choice.speaker)] {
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
    Ok(text)
}
