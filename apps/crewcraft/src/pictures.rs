//! Profile pictures in the app (task T561): an image file of this computer made the person's own picture, and what a refusal
//! says. Owns nothing of the connection: `signed_in` carries the requests. Used by the worker and by the command line.

use std::path::Path;

use crewcraft_proto::pictures::{MAX_PICTURED, PictureAnswer, PictureAsk};

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::library_commands::E_RATE_LIMITED;
use crate::room_commands::{file_failed, printable};
use crate::signed_in::{FileOpError, SignedInSession};
use crate::worker::{downloads_path, path_in};

/// The largest image file that is read to make a picture of.
const MAX_FILE: u64 = 64 * 1024 * 1024;
const E_BAD_FILE: u16 = 6;
const E_NO_STORAGE: u16 = 7;
const E_NO_SUCH_FILE: u16 = 9;

/// The image file at `path` as a profile picture, or why it cannot be one.
pub(crate) fn picture_at(path: &Path) -> Result<Vec<u8>, String> {
    let unread = |error: std::io::Error| format!("The picture could not be read ({error}).");
    let about = std::fs::metadata(path).map_err(unread)?;
    if !about.is_file() || about.len() > MAX_FILE {
        return Err("Choose an image file of at most 64 MB.".to_owned());
    }
    crewcraft_desktop_ui::picture_file(&std::fs::read(path).map_err(unread)?)
        .ok_or_else(|| "This is not a picture the app can read. Use a PNG, JPEG, GIF or WebP file.".to_owned())
}

pub(crate) fn why(error: LabError) -> Result<String, LabError> {
    let LabError::Chat(ChatError::Rejected(code)) = error else { return Err(error) };
    Ok(match code {
        E_BAD_FILE => "The server does not take this picture.",
        E_NO_STORAGE => "This server does not keep files.",
        E_NO_SUCH_FILE => "They have no picture.",
        E_RATE_LIMITED => "Too much at once. Try again in a moment.",
        _ => "The server refused this. Try again in a moment.",
    }
    .to_owned())
}

/// `picture`: who has one; `picture <file>`: the person's own is made of this image file; `picture none`: they have none;
/// `picture save <address> [| <folder>]`: that person's, into Downloads or another folder.
pub(crate) fn picture(session: &mut SignedInSession, what: &str) -> Result<String, String> {
    if !session.pictures_offered() {
        return Err("This server has no profile pictures.".to_owned());
    }
    let mut ask = |ask| session.picture(ask).map_err(|error| why(error).unwrap_or_else(|error| format!("Asking for it failed ({error:?}).")));
    if let Some(who) = what.strip_prefix("save ") {
        let (person, folder) = who.split_once('|').map_or((who, ""), |(person, folder)| (person, folder.trim()));
        let person = person.trim().to_lowercase();
        let Some((_, Some(PictureAnswer::Bytes(bytes)))) = Some(ask(PictureAsk::Of { person: person.clone() })?) else {
            return Err("The server did not answer with a picture.".to_owned());
        };
        let name = format!("{person}.{}", if bytes.starts_with(b"\x89PNG") { "png" } else { "jpg" });
        let to = if folder.is_empty() { downloads_path(&name) } else { path_in(Path::new(folder), &name) };
        let to = to.ok_or("There is no place for the file.")?;
        let written = std::fs::File::create_new(&to).and_then(|mut file| std::io::Write::write_all(&mut file, &bytes));
        written.map_err(|error| file_failed("Saving the picture", FileOpError::Local(error.kind())))?;
        let marked = if crate::saved_file::mark(&to) { "" } else { " It could not be marked as received from somebody else." };
        return Ok(format!("Saved {}.{marked}", printable(&to.display().to_string())));
    }
    match what {
        "" => {
            let (_, Some(PictureAnswer::List(people))) = ask(PictureAsk::List { known: 0 })? else {
                return Err("The server did not answer with a list.".to_owned());
            };
            let more = if people.len() == MAX_PICTURED { "\nThere may be more." } else { "" };
            let people: Vec<_> = people.iter().map(|(person, _)| printable(person)).collect();
            Ok(if people.is_empty() { "Nobody has a picture.".to_owned() } else { format!("{}{more}", people.join("\n")) })
        }
        "none" => ask(PictureAsk::Give { bytes: Vec::new() }).map(|_| "You have no picture now.".to_owned()),
        file => {
            let bytes = picture_at(Path::new(file))?;
            ask(PictureAsk::Give { bytes }).map(|_| "This is your picture now.".to_owned())
        }
    }
}
