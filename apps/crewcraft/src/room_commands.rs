//! The commands of the command-line chat about one person's own view of a room: read and unread, at the top of their
//! list or out of it, what it notifies of, and their sections (tasks T443, T447, T448); what a message said before it
//! was edited (task T479); and the calls the person had or missed (task T480). `main.rs` reads the line and
//! prints the answer; here each command runs on a signed-in session, so a test can drive it.

use crewcraft_client_core::sections::Edit;
use crewcraft_proto::room_settings::RoomSetting;

use crate::lab_client::LabError;
use crate::signed_in::SignedInSession;

/// The commands, for the chat's help.
pub const COMMANDS: &str = "read [<cursor>], unread [<cursor>], pin, unpin, hide, unhide, notify [all|mentions|nothing], sections, section put <name>|none|up|down|make <name>|remove <name>|raise <name>|lower <name>|rename <name> = <new name>, versions <cursor>, calls [missed]";

const NO_SETTINGS: &str = "This server keeps no personal room settings.";

/// Run `command` for `room` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, room: &str, command: &str) -> Option<Result<String, String>> {
    let (word, rest) = command.split_once(' ').unwrap_or((command, ""));
    let rest = rest.trim();
    Some(match word {
        "read" | "unread" => read(session, room, word == "read", rest),
        "pin" | "unpin" if rest.is_empty() => set(session, room, RoomSetting::Pinned, word == "pin"),
        "hide" | "unhide" if rest.is_empty() => set(session, room, RoomSetting::Hidden, word == "hide"),
        "notify" => notify(session, room, rest),
        "sections" if rest.is_empty() => sections(session),
        "section" => section(session, room, rest),
        "versions" => versions(session, room, rest),
        "calls" if matches!(rest, "" | "missed") => calls(session, rest == "missed"),
        _ => return None,
    })
}

/// `text` without what could change how a terminal shows the rest.
pub fn printable(text: &str) -> String {
    text.chars().filter(|character| !character.is_control() && !crewcraft_proto::room_details::hidden(*character)).collect()
}

fn failed(what: &str) -> impl Fn(LabError) -> String {
    move |error| format!("{what} failed ({error:?}).")
}

/// `read` marks the room read, or read through a message; `unread` marks it unread from the newest message of somebody
/// else, or from a given one. Both on all the person's devices.
fn read(session: &mut SignedInSession, room: &str, read: bool, cursor: &str) -> Result<String, String> {
    let word = if read { "read" } else { "unread" };
    let from = match cursor.parse::<u64>() {
        Ok(from @ 1..) => Some(from),
        _ if cursor.is_empty() => None,
        _ => return Err(format!("Use {word} or {word} <cursor>.")),
    };
    if !session.read_states() {
        return Err("This server does not keep what is read.".into());
    }
    let failed = failed("Marking");
    let (head, _) = session.sync(room).map_err(&failed)?;
    if read {
        session.mark_read(room, from.unwrap_or(head)).map_err(&failed)?;
    } else {
        session.mark_unread(room, from.unwrap_or(0)).map_err(&failed)?;
    }
    session.sync(room).map_err(&failed)?;
    Ok(session.read_state(room).map_or("Done.".into(), |state| format!("{} unread.", state.unread)))
}

/// `versions <cursor>`: what the message there said before each edit, newest first.
fn versions(session: &mut SignedInSession, room: &str, cursor: &str) -> Result<String, String> {
    let target = cursor.parse::<u64>().ok().filter(|cursor| *cursor != 0).ok_or("Use versions <cursor>.")?;
    if !session.versions_offered() {
        return Err("This server does not tell what a message said before it was edited.".into());
    }
    let (versions, older) = session.earlier_versions(room, target).map_err(failed("Reading the versions"))?;
    if versions.is_empty() {
        return Ok("It was not edited.".into());
    }
    let clock = Some(crate::local_clock::clock());
    let mut lines: Vec<String> = versions
        .iter()
        .map(|version| {
            let until = version.until_ms.map_or("Earlier".into(), |ms| format!("Until {}", crewcraft_desktop_ui::shown_time(clock, ms)));
            format!("{until}: {}", printable(&crewcraft_desktop_ui::text::source(&version.html).replace('\n', " ")))
        })
        .collect();
    lines.extend(older.then(|| "There are older ones.".to_owned()));
    Ok(lines.join("\n"))
}

/// `calls`: the newest calls of all the person's rooms; `calls missed`: only those they missed.
fn calls(session: &mut SignedInSession, missed: bool) -> Result<String, String> {
    if !session.call_history_offered() {
        return Err("This server does not list calls.".into());
    }
    let (calls, older) = session.past_calls(missed, 0).map_err(failed("Listing the calls"))?;
    if calls.is_empty() {
        return Ok(if missed { "You missed no calls." } else { "No calls yet." }.into());
    }
    // The room list says what the rooms are called.
    session.list_rooms().map_err(failed("Listing the rooms"))?;
    let clock = Some(crate::local_clock::clock());
    let mut lines: Vec<String> = calls
        .iter()
        .map(|call| {
            let person = session.direct_people().get(&call.room).filter(|person| !person.is_empty());
            let label = person.or_else(|| session.room_details().get(&call.room).map(|(name, _)| name)).unwrap_or(&call.room);
            let words = crewcraft_desktop_ui::call_words(call, session.email(), label);
            format!("{}: {} ({})", printable(label), printable(&words), crewcraft_desktop_ui::call_when(clock, call))
        })
        .collect();
    lines.extend(older.then(|| "There are older ones.".to_owned()));
    Ok(lines.join("\n"))
}

fn set(session: &mut SignedInSession, room: &str, setting: RoomSetting, on: bool) -> Result<String, String> {
    if !session.room_settings_offered() {
        return Err(NO_SETTINGS.into());
    }
    session.set_room_setting(room, setting, on).map(|_| "Done.".into()).map_err(failed("Room setting"))
}

/// `notify all|mentions|nothing`: what this room tells the person of, on all their devices; `notify` alone says it.
fn notify(session: &mut SignedInSession, room: &str, what: &str) -> Result<String, String> {
    let (setting, on) = match what {
        "" => {
            let rows = session.list_room_settings().map_err(failed("Notify"))?.ok_or(NO_SETTINGS)?;
            let settings = rows.into_iter().find(|row| row.room == room).map(|row| row.settings).unwrap_or_default();
            let now = if settings.muted {
                "nothing"
            } else if settings.mentions_only {
                "mentions"
            } else {
                "all"
            };
            return Ok(format!("Notifies of: {now}."));
        }
        "all" => (RoomSetting::MentionsOnly, false),
        "mentions" => (RoomSetting::MentionsOnly, true),
        "nothing" => (RoomSetting::Muted, true),
        _ => return Err("Use notify all|mentions|nothing.".into()),
    };
    set(session, room, setting, on)
}

/// `sections`: the person's own sections of their room list, with their rooms.
fn sections(session: &mut SignedInSession) -> Result<String, String> {
    let Some((_, sections)) = session.list_sections(0).map_err(failed("Sections"))? else { return Ok("No sections.".into()) };
    let lines = sections.iter().map(|section| {
        let rooms: Vec<_> = section.rooms.iter().map(|room| printable(room)).collect();
        format!("{}: {}", printable(&section.name), rooms.join(", "))
    });
    Ok(lines.collect::<Vec<_>>().join("\n"))
}

/// `section put <name>` puts this room in a section, `section none` in none, `section up` and `down` move it in its
/// section; `make`, `remove`, `raise`, `lower` and `rename <name> = <new name>` change a section.
fn section(session: &mut SignedInSession, room: &str, what: &str) -> Result<String, String> {
    let (verb, name) = what.split_once(' ').unwrap_or((what, ""));
    let (room, name) = (room.to_owned(), name.trim().to_owned());
    let edit = match (verb, name.is_empty()) {
        ("none", true) => Edit::Put { room, section: None },
        ("up" | "down", true) => Edit::MoveRoom { room, up: verb == "up" },
        ("put", false) => Edit::Put { room, section: Some(name) },
        ("make", false) => Edit::Make { name, room: None },
        ("remove", false) => Edit::Remove { name },
        ("raise" | "lower", false) => Edit::Move { name, up: verb == "raise" },
        ("rename", false) if let Some((name, to)) = name.split_once('=') => Edit::Rename { name: name.trim().to_owned(), to: to.trim().to_owned() },
        _ => {
            let use_it = "Use section put <name>|none|up|down|make <name>|remove <name>|raise <name>|lower <name>|rename <name> = <new name>.";
            return Err(use_it.into());
        }
    };
    let mut now = session.list_sections(0).map_err(failed("Section"))?.unwrap_or_default();
    match session.edit_sections(&mut now, &edit).map_err(failed("Section"))? {
        Ok(()) => Ok("Done.".into()),
        Err(refused) => Err(refused.to_string()),
    }
}
