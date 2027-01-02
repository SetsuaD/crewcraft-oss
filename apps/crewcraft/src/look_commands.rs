//! How the apps of everybody look, for an administrator on the command line (task T654): the commands `server-look …`.
//!
//! Owns: the words, and the answer in lines. What a refusal means is in `people_commands`. Called by `main` and `people_commands`;
//! calls `signed_in` and, for a theme file, `look_file`.

use std::path::Path;

use crewcraft_desktop_ui::server_look::{colors_word, theme_line};
use crewcraft_proto::administration::AdminAct;
use crewcraft_proto::server_look::{Colors, LookAct, LookNow};
use crewcraft_ui_model::administration::Administered;

use crate::look_file::{logo_at, logo_said, theme_at};
use crate::people_commands::failed;
use crate::room_commands::printable;
use crate::server_endpoint::ServerEndpoint;
use crate::signed_in::SignedInSession;

/// The commands, for the chat's help.
pub const COMMANDS: &str = "server-look, server-look name <name>|none, server-look theme <id>|none, server-look colors device|light|dark, server-look logo <picture file>|none, server-look add <theme file> [| <group>, <group>], server-look for <id> everybody|<group>, <group>, server-look remove <id>";

/// Run `command` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, endpoint: &ServerEndpoint, command: &str) -> Option<Result<String, String>> {
    let (word, rest) = command.split_once(' ').unwrap_or((command, ""));
    if word != "server-look" {
        return None;
    }
    let (what, rest) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
    Some(act_of(session, endpoint, what, rest.trim()).and_then(|act| ask(session, endpoint, act)).map(|now| look_said(&now)))
}

fn act_of(session: &mut SignedInSession, endpoint: &ServerEndpoint, what: &str, rest: &str) -> Result<LookAct, String> {
    let usage = || format!("Use {COMMANDS}.");
    Ok(match (what, rest) {
        ("", _) => LookAct::Read,
        (_, "") => return Err(usage()),
        ("name" | "theme" | "colors", _) => {
            // The server takes all three at once.
            let mut settings = ask(session, endpoint, LookAct::Read)?.settings;
            let given = Some(rest.to_owned()).filter(|rest| rest != "none");
            match (what, rest) {
                ("name", _) => settings.organization = given,
                ("theme", _) => settings.theme = given,
                (_, "device") => settings.colors = Colors::AsDevice,
                (_, "light") => settings.colors = Colors::Light,
                (_, "dark") => settings.colors = Colors::Dark,
                _ => return Err(usage()),
            }
            LookAct::Set(settings)
        }
        ("logo", "none") => LookAct::Logo(None),
        ("logo", path) => LookAct::Logo(Some(logo_at(Path::new(path))?)),
        ("add", _) => {
            let (path, groups) = rest.split_once('|').unwrap_or((rest, ""));
            LookAct::Add { file: theme_at(Path::new(path.trim()))?, groups: groups_in(groups) }
        }
        ("for", _) => match rest.split_once(' ') {
            Some((theme, "everybody")) => LookAct::For { theme: theme.to_owned(), groups: Vec::new() },
            Some((theme, groups)) if !groups_in(groups).is_empty() => LookAct::For { theme: theme.to_owned(), groups: groups_in(groups) },
            _ => return Err(usage()),
        },
        ("remove", _) => LookAct::Remove { theme: rest.to_owned() },
        _ => return Err(usage()),
    })
}

fn groups_in(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect()
}

fn ask(session: &mut SignedInSession, endpoint: &ServerEndpoint, act: LookAct) -> Result<LookNow, String> {
    let act = AdminAct::Look(act);
    match session.administer(endpoint, act.clone()).map_err(|error| failed(&act, error))? {
        Administered::Look(now) => Ok(now),
        _ => Err("The server's answer was not understood.".into()),
    }
}

/// How it is, in lines.
pub(crate) fn look_said(now: &LookNow) -> String {
    let settings = &now.settings;
    let mut lines = vec![
        format!("Organization: {}", settings.organization.as_deref().map_or("no name given".into(), printable)),
        format!("Theme to begin with: {}", settings.theme.as_deref().map_or("the app's own".into(), printable)),
        format!("Colors: {}", colors_word(settings.colors)),
        format!("Logo: {}", logo_said(now.logo.as_deref())),
    ];
    lines.extend(now.themes.iter().map(|theme| format!("Theme {}: {}", printable(&theme.id), printable(&theme_line(theme)))));
    if !now.groups.is_empty() {
        lines.push(format!("Groups of people: {}", printable(&now.groups.join(", "))));
    }
    lines.join("\n")
}
