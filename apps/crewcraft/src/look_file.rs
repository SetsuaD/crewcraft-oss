//! How the organization wants the app to look (task T653), kept between runs: the file `server-look` in the app's data folder,
//! so the sign-in page looks like that too, and so does the app without a connection.
//!
//! Owns: whether a look arrived whole, reading and writing that file, in the format of `crewcraft_proto::server_look`, reading a
//! theme file that an administrator gives (task T654), and the command `look` of the text interface. Called by `app`,
//! `chat_session`, `worker`, `look_commands` and `main`. The server the person signs in to says what is in the file, and it holds
//! nothing about anyone.

use std::io::Read;
use std::path::Path;

use crewcraft_proto::server_look::{Colors, LookHash, MAX_THEME, ServerLook};
use crewcraft_theme::load_addon;
use sha2::{Digest, Sha256};

use crate::room_commands::printable;
use crate::signed_in::SignedInSession;

/// The file's name in the data folder.
pub const LOOK_FILE: &str = "server-look";

/// What the command list says of `look`.
pub const COMMANDS: &str = "look";

/// The look a server sent as `bytes` with its `hash`, if it arrived whole and this app can read it.
pub fn arrived(hash: &LookHash, bytes: &[u8]) -> Option<ServerLook> {
    (Sha256::digest(bytes).as_slice() == hash).then(|| ServerLook::decode(bytes).ok()).flatten()
}

/// The theme file at `path`, or why it cannot be one of a server's.
pub fn theme_at(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).map_err(|error| format!("The file was not read: {error}."))?;
    // One more than is allowed, so that a larger one is refused as that.
    file.take(MAX_THEME as u64 + 1).read_to_end(&mut bytes).map_err(|error| format!("The file was not read: {error}."))?;
    load_addon(&bytes).map(|_| bytes).map_err(|error| format!("This theme cannot be used: {error}."))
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
    ];
    lines.extend(look.themes.iter().map(|file| match load_addon(file) {
        Ok(addon) => format!("Theme {} {}: {}", addon.theme.id, addon.theme.version, printable(&addon.theme.name)),
        Err(error) => format!("A theme that this app cannot use: {error}"),
    }));
    lines.join("\n")
}
