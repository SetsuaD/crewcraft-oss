//! How the organization wants the app to look (task T653), kept between runs: the file `server-look` in the app's data folder,
//! so the sign-in page looks like that too, and so does the app without a connection.
//!
//! Owns: whether a look arrived whole, reading and writing that file, in the format of `crewcraft_proto::server_look`, reading a
//! theme file or a logo that an administrator gives (tasks T654 and T655), and the command `look` of the text interface. Called by `app`,
//! `chat_session`, `worker`, `look_commands` and `main`. The server the person signs in to says what is in the file, and it holds
//! nothing about anyone.

use std::io::Read;
use std::path::Path;

use crewcraft_desktop_ui::logo::logo_file;
use crewcraft_proto::server_look::{Colors, LookHash, MAX_THEME, ServerLook, logo_size};
use crewcraft_theme::load_addon;
use sha2::{Digest, Sha256};

use crate::room_commands::printable;
use crate::signed_in::SignedInSession;

/// The file's name in the data folder.
pub const LOOK_FILE: &str = "server-look";

/// The largest image file that is read to make a logo of.
const MAX_IMAGE: u64 = 64 * 1024 * 1024;

/// What the command list says of `look`.
pub const COMMANDS: &str = "look";

/// The look a server sent as `bytes` with its `hash`, if it arrived whole and this app can read it.
pub fn arrived(hash: &LookHash, bytes: &[u8]) -> Option<ServerLook> {
    (Sha256::digest(bytes).as_slice() == hash).then(|| ServerLook::decode(bytes).ok()).flatten()
}

/// The theme file at `path`, or why it cannot be one of a server's.
pub fn theme_at(path: &Path) -> Result<Vec<u8>, String> {
    // One more than is allowed, so that a larger one is refused as that.
    let bytes = start_of(path, MAX_THEME as u64 + 1)?;
    load_addon(&bytes).map(|_| bytes).map_err(|error| format!("This theme cannot be used: {error}."))
}

/// The image file at `path` as an organization's logo, or why it cannot be one.
pub fn logo_at(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = start_of(path, MAX_IMAGE + 1)?;
    if bytes.len() as u64 > MAX_IMAGE {
        return Err("Choose an image file of at most 64 MB.".to_owned());
    }
    logo_file(&bytes)
        .ok_or_else(|| "This is not a picture the app can read. Use a PNG, JPEG, GIF or WebP file of at most 8192 pixels a side.".to_owned())
}

/// The first `most` bytes of the file at `path`.
fn start_of(path: &Path, most: u64) -> Result<Vec<u8>, String> {
    let unread = |error: std::io::Error| format!("The file was not read: {error}.");
    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|file| file.take(most).read_to_end(&mut bytes)).map_err(unread)?;
    Ok(bytes)
}

/// How large a logo is, or that there is none.
pub(crate) fn logo_said(logo: Option<&[u8]>) -> String {
    logo.and_then(logo_size).map_or("none".to_owned(), |(width, height)| format!("{width} by {height} pixels"))
}

/// What is kept in `dir`. Nothing of a file that is not there, or that does not check out: the server is asked again anyway.
pub fn load(dir: &Path) -> ServerLook {
    std::fs::read(dir.join(LOOK_FILE)).ok().and_then(|bytes| ServerLook::decode(&bytes).ok()).unwrap_or_default()
}

/// Keep `look` in `dir`.
pub fn keep(dir: &Path, look: &ServerLook) -> Result<(), String> {
    let bytes = look.encode().map_err(|error| format!("The look of your organization was not saved ({error:?})."))?;
    crate::unsent_file::replace(dir, LOOK_FILE, &bytes)
        .map_err(|error| format!("The look of your organization holds until CrewCraft closes: it could not be saved ({error})."))
}

/// Run `command` if it is `look`: what to say, or why not. `None` for any other command.
pub fn run(session: &mut SignedInSession, command: &str) -> Option<Result<String, String>> {
    (command == COMMANDS).then(|| {
        if !session.server_look_offered() {
            return Err("This server does not say how the app is to look.".into());
        }
        let look = session.server_look(LookHash::default()).map_err(|_| "The server's look was not read, or this app cannot use it.".to_owned())?;
        Ok(look.map(|(_, look)| said(&look)).unwrap_or_default())
    })
}

fn said(look: &ServerLook) -> String {
    let colors = match look.colors {
        Colors::AsDevice => "as the device is set",
        Colors::Light => "light",
        Colors::Dark => "dark",
    };
    let mut lines = vec![
        format!("Organization: {}", look.organization.as_deref().map_or("no name given".into(), printable)),
        format!("Theme to begin with: {}", look.theme.as_deref().map_or("the app's own".into(), printable)),
        format!("Colors: {colors}"),
        format!("Logo: {}", logo_said(look.logo.as_deref())),
    ];
    lines.extend(look.themes.iter().map(|file| match load_addon(file) {
        Ok(addon) => format!("Theme {} {}: {}", addon.theme.id, addon.theme.version, printable(&addon.theme.name)),
        Err(error) => format!("A theme that this app cannot use: {error}"),
    }));
    lines.join("\n")
}
