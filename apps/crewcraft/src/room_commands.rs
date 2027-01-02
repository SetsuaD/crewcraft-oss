//! The commands of the command-line chat about a room's messages with their files (task T529) and one person's own view
//! of it: read and unread, at the top of their
//! list or out of it, what it notifies of, and their sections (tasks T443, T447, T448); what a message said before it
//! was edited (task T479); the calls the person had or missed (task
//! T480); a search over all their messages (task T492) and files (T493); and who is there, with what the person shows themself (task T481). `main.rs` reads the line and
//! prints the answer; here each command runs on a signed-in session, so a test can drive it.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use crewcraft_client_core::room_view::{Importance, Shown as Entry};
use crewcraft_client_core::sections::Edit;
use crewcraft_proto::directory::{Card, DirectoryAnswer, DirectoryAsk, Entry as Person, Field};
use crewcraft_proto::feedback::{Feedback, Kind, MAX_DETAILS, MAX_TITLE, Severity};
use crewcraft_proto::find::{Ask, Scope};
use crewcraft_proto::later::{Act, Draft, Every, Waiting};
use crewcraft_proto::link_previews::{Looked, Preview};
use crewcraft_proto::people_groups::Group;
use crewcraft_proto::polls::{MAX_CHOICES, NewPoll, Polls};
use crewcraft_proto::presence::{
    Absence, Choice, MAX_ABSENCE_CHARS, MAX_STATUS_CHARS, MAX_STATUS_MINUTES, NOT_HERE, Shown, valid_absence_text, valid_text,
};
use crewcraft_proto::reports::{Handle, Report};
use crewcraft_proto::room_settings::RoomSetting;
use crewcraft_proto::suggestions::Suggested;
use crewcraft_proto::work_hours::Hours;

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::signed_in::{FileOpError, SignedInSession};
use crate::worker::{downloads_path, path_in};

/// The commands, for the chat's help.
pub const COMMANDS: &str = "sync, send <file> [| <message>], save <cursor> [<folder>], voice <seconds>, voice play <cursor>, read [<cursor>], unread [<cursor>], pin, unpin, hide, unhide, notify [all|mentions|nothing], sections, section put <name>|none|up|down|make <name>|remove <name>|raise <name>|lower <name>|rename <name> = <new name>, versions <cursor>, calls [missed], search [--active|--archive|--here] [--every] <words>, files [--images|--documents] [--here] [--every] [<words>], every-room [<words>], look <room> [<cursor>], status [automatic|available|busy|dnd|back-soon|away|offline [for <minutes>] [<message>]], out-of-office [off|[from <YYYY-MM-DD HH:MM>] until <YYYY-MM-DD HH:MM> [<message>]], working-hours [off|<mon-fri> <HH:MM> <HH:MM>], people [<words>], card [<address>], card name|title|department|manager|phone|location <text>|none, picture [<file>|none], picture save <address> [| <folder>], writing, seen, receipts [on|off], groups, report <cursor> [<why>], reports [close|delete <number>], feedback idea|problem [--little|--stops-me|--stops-all] <title> | <details>, later [every <day|weekday|week|2weeks|month> [until <YYYY-MM-DD>]] <YYYY-MM-DD HH:MM> <text>, waiting [now|delete <number>], suggestions [send|delete <number>], suggestions send <number> <other text>, suggestions later <number> <YYYY-MM-DD HH:MM>, poll [--several] [--named] <question> | <choice> | <choice>..., polls [<cursor>], links <cursor>, vote <cursor> <number>...|none, poll-close <cursor>";

const NO_POLLS: &str = "This server has no polls.";
/// How long `links` waits for what the server looks up.
const LINKS_WAIT: Duration = Duration::from_secs(15);
const NO_LATER: &str = "This server does not send messages later.";
const NO_REPORTS: &str = "This server does not take reports.";
const NO_RECEIPTS: &str = "This server does not say who has read a message.";

const NO_SETTINGS: &str = "This server keeps no personal room settings.";

/// Run `command` for `room` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, room: &str, command: &str) -> Option<Result<String, String>> {
    let (word, rest) = command.split_once(' ').unwrap_or((command, ""));
    let rest = rest.trim();
    Some(match word {
        "sync" if rest.is_empty() => sync(session, room),
        "send" => send(session, room, rest),
        "save" => save(session, room, rest),
        "voice" => crate::voice_clip::command(session, &*crate::call_sound::system_devices(), room, rest),
        "read" | "unread" => read(session, room, word == "read", rest),
        "pin" | "unpin" if rest.is_empty() => set(session, room, RoomSetting::Pinned, word == "pin"),
        "hide" | "unhide" if rest.is_empty() => set(session, room, RoomSetting::Hidden, word == "hide"),
        "notify" => notify(session, room, rest),
        "sections" if rest.is_empty() => sections(session),
        "section" => section(session, room, rest),
        "versions" => versions(session, room, rest),
        "status" => status(session, rest),
        "out-of-office" => out_of_office(session, rest),
        "working-hours" => working_hours(session, rest),
        "people" => people(session, rest),
        "card" => card(session, rest),
        "picture" => crate::pictures::picture(session, rest),
        "writing" if rest.is_empty() => writing(session, room),
        "seen" if rest.is_empty() => seen(session, room),
        "receipts" => receipts(session, rest),
        "groups" if rest.is_empty() => groups(session, room),
        "poll" => ask(session, room, rest),
        "polls" => polls(session, room, rest),
        "links" => links(session, room, rest),
        "vote" => vote(session, room, rest),
        "poll-close" => close_poll(session, room, rest),
        "later" => later(session, room, rest),
        "waiting" => waiting(session, rest),
        "suggestions" => suggestions(session, rest),
        "report" => report(session, room, rest),
        "reports" => reports(session, rest),
        "feedback" => feedback(session, rest),
        "search" => search(session, room, rest),
        "files" => files(session, room, rest),
        "every-room" => every_room(session, rest),
        "look" => look(session, rest),
        "calls" if matches!(rest, "" | "missed") => calls(session, rest == "missed"),
        _ => return None,
    })
}

/// `text` without what could change how a terminal shows the rest.
pub fn printable(text: &str) -> String {
    text.chars().filter(|character| !character.is_control() && !crewcraft_proto::room_details::hidden(*character)).collect()
}

fn failed(what: &str) -> impl Fn(LabError) -> String {
    move |error| match error {
        LabError::Chat(ChatError::Rejected(crate::rule_commands::E_NOT_BY_RULE)) => crate::rule_commands::NOT_BY_RULE.to_owned(),
        error => format!("{what} failed ({error:?})."),
    }
}

/// `sync`: the room's messages, each with when it was sent (T439), its mark (T441), who wrote a forwarded one (T440), what
/// it says and the files it carries.
fn sync(session: &mut SignedInSession, room: &str) -> Result<String, String> {
    let (head, shown) = session.sync(room).map_err(failed("Sync"))?;
    let times: BTreeMap<_, _> = session.sent_times(room).into_iter().collect();
    let origins: BTreeMap<_, _> = session.origins(room).into_iter().collect();
    let marks: BTreeMap<_, _> = session.marks_in(room).into_iter().collect();
    let files = session.attachments(room);
    let clock = Some(crate::local_clock::clock());
    let mut lines = Vec::new();
    for entry in shown {
        let Entry::Line(line) = entry else { continue };
        let sent = times.get(&line.cursor).map_or(String::new(), |ms| format!("{} ", crewcraft_desktop_ui::shown_time(clock, *ms)));
        let mark = marks.get(&line.cursor).map_or("", |mark| if *mark == Importance::Urgent { "(urgent) " } else { "(important) " });
        let origin = origins.get(&line.cursor).map_or(String::new(), |origin| format!("(from {}) ", printable(&origin.author)));
        let text = crewcraft_desktop_ui::text::source(&line.html).lines().map(printable).collect::<Vec<_>>().join("\n  ");
        lines.push(format!("{} {sent}{} {mark}{origin}{text}", line.cursor, printable(&line.author)));
        let carried = files.get(&line.cursor).into_iter().flatten();
        lines.extend(carried.map(|file| format!("  file: {} ({})", printable(&file.name), crewcraft_desktop_ui::short_size(file.size))));
    }
    lines.push(format!("History through {head}."));
    Ok(lines.join("\n"))
}

/// Why a file was not sent or saved.
pub(crate) fn file_failed(what: &str, error: FileOpError) -> String {
    match error {
        FileOpError::Local(kind) => format!("{what} failed: this computer could not read or write it ({kind})."),
        FileOpError::Lab(LabError::Chat(ChatError::Unsupported)) => "This server does not keep files.".into(),
        FileOpError::Lab(error) => failed(what)(error),
    }
}

/// `send <file> [| <message>]`: a file of this computer, with a message or alone.
fn send(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    let (path, text) = rest.split_once('|').unwrap_or((rest, ""));
    if path.trim().is_empty() {
        return Err("Use send <file> [| <message>].".into());
    }
    let file = session.upload(room, Path::new(path.trim()), &mut |_, _| {}).map_err(|error| file_failed("Sending the file", error))?;
    let cursor = session.post_files(room, text.trim(), vec![file.file]).map_err(failed("Post"))?;
    Ok(format!("Sent {} at {cursor}.", printable(&file.name)))
}

/// `save <cursor> [<folder>]`: the files of the message there, into Downloads or another folder. A file that is there
/// already is never written over.
fn save(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    let (cursor, folder) = rest.split_once(' ').unwrap_or((rest, ""));
    let cursor = cursor.parse::<u64>().ok().filter(|cursor| *cursor != 0).ok_or("Use save <cursor> [<folder>].")?;
    session.sync(room).map_err(failed("Sync"))?;
    let files = session.attachments(room).remove(&cursor).ok_or_else(|| format!("No files at {cursor}."))?;
    let mut lines = Vec::new();
    for file in files {
        let to = if folder.trim().is_empty() { downloads_path(&file.name) } else { path_in(Path::new(folder.trim()), &file.name) };
        let to = to.ok_or("There is no place for the file.")?;
        if let Err(error) = session.download_to(file.file, file.size, &to) {
            lines.push(file_failed(&format!("Saving {}", printable(&file.name)), error));
            return Err(lines.join("\n"));
        }
        // As the window does: the system takes care with what came from somebody else.
        let marked = if crate::saved_file::mark(&to) { "" } else { " It could not be marked as received from somebody else." };
        lines.push(format!("Saved {}.{marked}", printable(&to.display().to_string())));
    }
    Ok(lines.join("\n"))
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

/// `poll [--several] [--named] <question> | <choice> | <choice>...`
fn ask(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    let (mut several, mut named, mut asked) = (false, false, rest.trim());
    while let Some((option, others)) = asked.split_once(' ').filter(|(option, _)| option.starts_with("--")) {
        match option {
            "--several" => several = true,
            "--named" => named = true,
            _ => return Err(format!("{} is not an option of poll.", printable(option))),
        }
        asked = others.trim_start();
    }
    let mut parts = asked.split('|').map(|part| part.trim().to_owned());
    let poll = NewPoll { question: parts.next().unwrap_or_default(), choices: parts.collect(), several, named };
    if let Some(problem) = poll.problem() {
        return Err(crewcraft_desktop_ui::polls::problem_words(problem));
    }
    if !session.polls_offered() {
        return Err(NO_POLLS.into());
    }
    let cursor = session.post_poll(room, poll).map_err(failed("Asking it"))?;
    Ok(format!("The poll is asked, as message {cursor}."))
}

/// `polls [<cursor>]`: the room's polls with what was chosen, and in the one at the cursor by whom.
fn polls(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    if !session.polls_offered() {
        return Err(NO_POLLS.into());
    }
    let named = if rest.is_empty() { 0 } else { rest.parse::<u64>().map_err(|_| "The number of a message is a whole number.")? };
    let Polls { polls, names } =
        session.polls(room, 0, named).map_err(failed("The polls"))?.polls.unwrap_or(Polls { polls: Vec::new(), names: Vec::new() });
    let mut lines = Vec::new();
    for poll in polls.iter().filter(|poll| named == 0 || poll.cursor == named) {
        lines.push(format!("{} {} ({})", poll.cursor, printable(&poll.question), crewcraft_desktop_ui::polls::state_words(poll)));
        for (at, (choice, votes)) in poll.choices.iter().enumerate() {
            let mine = if poll.mine >> at & 1 == 1 { "*" } else { " " };
            let of: Vec<_> = names.iter().filter(|(of, _)| named != 0 && usize::from(*of) == at).map(|(_, person)| printable(person)).collect();
            lines.push(format!("  {mine}{}. {}: {votes} {}", at + 1, printable(choice), of.join(", ")).trim_end().to_owned());
        }
    }
    Ok(if lines.is_empty() { "There is no such poll here.".into() } else { lines.join("\n") })
}

/// `links <cursor>`: what is behind the links in that message. It waits a while for what the server has to look up.
fn links(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    if !session.link_previews_offered() {
        return Err("This server does not look behind links.".into());
    }
    let cursor = rest.parse::<u64>().map_err(|_| "Use links <cursor>, with the number of a message.")?;
    let (_, shown) = session.sync(room).map_err(failed("Sync"))?;
    let html = shown.iter().find_map(|entry| match entry {
        Entry::Line(line) if line.cursor == cursor => Some(line.html.as_str()),
        _ => None,
    });
    let addresses = crate::link_previews::links_in(html.ok_or("There is no such message here.")?);
    if addresses.is_empty() {
        return Ok("That message has no link that a server looks behind.".into());
    }
    let until = Instant::now() + LINKS_WAIT;
    let rows = loop {
        let rows = session.link_previews(&addresses).map_err(failed("The links"))?;
        if !rows.contains(&Looked::Waiting) || Instant::now() >= until {
            break rows;
        }
        std::thread::sleep(Duration::from_millis(300));
    };
    let mut lines = Vec::new();
    for (address, row) in addresses.iter().zip(rows) {
        lines.push(printable(address));
        match row {
            Looked::Nothing => lines.push("  nothing to show".into()),
            Looked::Waiting => lines.push("  the server is still looking: try again".into()),
            Looked::Found(Preview { title, text }) => {
                lines.extend([title, text].iter().filter(|words| !words.is_empty()).map(|words| format!("  {}", printable(words))));
            }
        }
    }
    Ok(lines.join("\n"))
}

/// `vote <cursor> <number>...|none`: choose these, and none of the others.
fn vote(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    const USE: &str = "vote <cursor> <number of a choice>..., or vote <cursor> none";
    let mut words = rest.split_whitespace();
    let cursor = words.next().and_then(|cursor| cursor.parse::<u64>().ok()).ok_or(USE)?;
    let mut choices = 0;
    let chosen: Vec<&str> = words.collect();
    if chosen.is_empty() {
        return Err(USE.into());
    }
    if chosen != ["none"] {
        for number in chosen {
            let number = number.parse::<usize>().ok().filter(|number| (1..=MAX_CHOICES).contains(number)).ok_or(USE)?;
            choices |= 1 << (number - 1);
        }
    }
    session.vote(room, cursor, choices).map_err(failed("Voting"))?;
    polls(session, room, &cursor.to_string())
}

/// `poll-close <cursor>`
fn close_poll(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    let cursor = rest.parse::<u64>().map_err(|_| "poll-close <cursor>")?;
    session.close_poll(room, cursor).map_err(failed("Closing it"))?;
    polls(session, room, rest)
}

/// `<day|weekday|week|2weeks|month> [until <YYYY-MM-DD>] <rest>`: how often, the last day, which is in a year if it is not said,
/// and the rest.
pub(crate) fn every_until(rest: &str) -> Option<(Every, String, &str)> {
    let (every, rest) = rest.split_once(' ')?;
    let every = match every {
        "day" => Every::Day,
        "weekday" => Every::Weekday,
        "week" => Every::Week,
        "2weeks" => Every::TwoWeeks,
        "month" => Every::Month,
        _ => return None,
    };
    let Some(rest) = rest.strip_prefix("until ") else {
        return Some((every, crewcraft_desktop_ui::later::latest_day(crate::local_clock::clock()), rest));
    };
    let (day, rest) = rest.split_once(' ')?;
    Some((every, day.to_owned(), rest))
}

/// `later [every <day|weekday|week|2weeks|month> [until <YYYY-MM-DD>]] <YYYY-MM-DD HH:MM> <text>`: the server sends the text at
/// that time, in the time zone of this computer, and again until that day (task T563), or for a year.
fn later(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    const USE: &str = "Use later [every <day|weekday|week|2weeks|month> [until <YYYY-MM-DD>]] <YYYY-MM-DD HH:MM> <text>.";
    let clock = crate::local_clock::clock();
    let (every, rest) = match rest.strip_prefix("every ") {
        None => (None, rest),
        Some(rest) => every_until(rest).map(|(every, last_day, rest)| (Some((every, last_day)), rest)).ok_or(USE)?,
    };
    // The date, the time, and everything after them.
    let split = rest.match_indices(' ').nth(1).map_or((rest, ""), |(at, _)| rest.split_at(at));
    let at_ms = crewcraft_desktop_ui::later::read_time(clock, split.0)?;
    let text = split.1.trim().to_owned();
    if text.is_empty() {
        return Err(USE.into());
    }
    if !session.later_offered() {
        return Err(NO_LATER.into());
    }
    let draft = Draft { room: room.to_owned(), at_ms, importance: None, quoted: None, text, files: Vec::new() };
    if let Some((every, last_day)) = every {
        if !session.repeats_offered() {
            return Err("This server does not send a message again and again.".into());
        }
        let repeat = crewcraft_desktop_ui::later::repeat(clock, at_ms, every, &last_day)?;
        let (times, last_ms) = (repeat.times.len() + 1, repeat.times.last().copied().unwrap_or(at_ms));
        let number = session.send_repeatedly(draft, repeat).map_err(failed("Sending it later"))?;
        let [first, last] = [at_ms, last_ms].map(|at_ms| crewcraft_desktop_ui::shown_time(Some(clock), at_ms));
        return Ok(format!("It is sent {times} times, first {first}, last {last}. It waits as number {number}."));
    }
    let number = session.send_later(draft).map_err(failed("Sending it later"))?;
    Ok(format!("It is sent {}. It waits as number {number}.", crewcraft_desktop_ui::shown_time(Some(clock), at_ms)))
}

/// `waiting [now|delete <number>]`: the person's messages that wait to be sent, in every room.
fn waiting(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    if !session.later_offered() {
        return Err(NO_LATER.into());
    }
    let mut waiting = session.waiting(None).map_err(failed("What waits"))?;
    if let Some((what @ ("now" | "delete"), number)) = rest.split_once(' ') {
        let number = number.trim().parse::<u64>().map_err(|_| "The number of a message is a whole number.")?;
        let one = waiting.iter().find(|one| one.number == number).ok_or("No message waits under that number.")?;
        let act = if what == "now" { Act::Change { number, at_ms: 0, text: one.text.clone() } } else { Act::Remove(number) };
        waiting = session.waiting(Some(act)).map_err(failed("Changing it"))?;
    } else if !rest.is_empty() {
        return Err("waiting, waiting now <number> or waiting delete <number>".into());
    }
    if waiting.is_empty() {
        return Ok("No message waits to be sent.".into());
    }
    let clock = Some(crate::local_clock::clock());
    let line = |one: &Waiting| {
        let at = if one.at_ms == 0 { "now".to_owned() } else { crewcraft_desktop_ui::shown_time(clock, one.at_ms) };
        let stopped = one.stopped.map(|why| format!(" ({})", crewcraft_desktop_ui::later::stopped_words(why))).unwrap_or_default();
        let files = if one.files == 0 { String::new() } else { format!(" [files: {}]", one.files) };
        let again = one.again.as_ref().zip(clock).map(|(again, clock)| format!(" ({})", crewcraft_desktop_ui::later::again_words(clock, again)));
        let again = again.unwrap_or_default();
        format!("{} {at} {}{again}{stopped}: {}{files}", one.number, printable(&one.room), printable(&one.text.replace('\n', " ")))
    };
    Ok(waiting.iter().map(line).collect::<Vec<_>>().join("\n"))
}

/// `suggestions [send|delete <number>]`, `suggestions send <number> <other text>` and `suggestions later <number> <time>`
/// (task T553): the messages that services suggest to the person, who alone sends them.
fn suggestions(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    const USAGE: &str =
        "Use suggestions, suggestions send <number> [<other text>], suggestions later <number> <YYYY-MM-DD HH:MM> or suggestions delete <number>.";
    let clock = crate::local_clock::clock();
    let suggested = session.suggestions().map_err(failed("What is suggested"))?;
    if !rest.is_empty() {
        let (what, rest) = rest.split_once(' ').ok_or(USAGE)?;
        let (number, more) = rest.split_once(' ').map_or((rest, ""), |(number, more)| (number, more.trim()));
        let number = number.parse::<u64>().map_err(|_| USAGE)?;
        let one = suggested.iter().find(|one| one.number == number).ok_or("Nothing is suggested under that number.")?;
        let (act, done) = match (what, more) {
            ("send", "") => (Act::Change { number, at_ms: 0, text: one.text.clone() }, "It is being sent."),
            ("send", other) => (Act::Change { number, at_ms: 0, text: other.to_owned() }, "It is being sent."),
            ("later", time) if !time.is_empty() => {
                let at_ms = crewcraft_desktop_ui::later::read_time(clock, time)?;
                (Act::Change { number, at_ms, text: one.text.clone() }, "It waits for its time: see waiting.")
            }
            ("delete", "") => (Act::Remove(number), "It is not sent."),
            _ => return Err(USAGE.into()),
        };
        session.waiting(Some(act)).map_err(failed("Doing that"))?;
        return Ok(done.into());
    }
    if suggested.is_empty() {
        return Ok("No service suggests a message.".into());
    }
    let line = |one: &Suggested| {
        let shown = |label: &str, text: &str| {
            if text.is_empty() { String::new() } else { format!("\n    {label}: {}", printable(&text.replace('\n', " "))) }
        };
        let (by, room) = (printable(&one.by), printable(&one.room));
        let at = crewcraft_desktop_ui::shown_time(Some(clock), one.made_ms);
        format!(
            "{} {at} {by} to {room}: {}{}{}",
            one.number,
            printable(&one.text.replace('\n', " ")),
            shown("Answers", &one.answers),
            shown("Note", &one.note)
        )
    };
    Ok(suggested.iter().map(line).collect::<Vec<_>>().join("\n"))
}

/// `report <cursor> [<why>]`: tell the moderators about the message there.
fn report(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    let (cursor, reason) = rest.split_once(' ').unwrap_or((rest, ""));
    let target = cursor.parse::<u64>().ok().filter(|cursor| *cursor != 0).ok_or("Use report <cursor>, and why.")?;
    if !session.reports_offered() {
        return Err(NO_REPORTS.into());
    }
    session.report(room, target, reason.trim()).map_err(failed("Reporting it"))?;
    Ok("It is reported to the moderators.".into())
}

/// `feedback idea|problem [--little|--stops-me|--stops-all] <title> | <details>`: tell whoever looks after the app.
fn feedback(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    const USAGE: &str = "Use feedback idea <title> | <details>, or feedback problem [--little|--stops-me|--stops-all] <title> | <details>.";
    let (what, mut said) = rest.split_once(' ').ok_or(USAGE)?;
    let mut severity = Severity::Annoying;
    if let Some((option, others)) = said.trim_start().split_once(' ').filter(|(option, _)| option.starts_with("--")) {
        severity = match (what, option) {
            ("problem", "--little") => Severity::Little,
            ("problem", "--stops-me") => Severity::StopsMe,
            ("problem", "--stops-all") => Severity::StopsAll,
            _ => return Err(USAGE.into()),
        };
        said = others;
    }
    let kind = match what {
        "idea" => Kind::Idea,
        "problem" => Kind::Problem(severity),
        _ => return Err(USAGE.into()),
    };
    let (title, details) = said.split_once('|').map(|(title, details)| (title.trim(), details.trim())).ok_or(USAGE)?;
    if title.is_empty() || details.is_empty() {
        return Err(USAGE.into());
    }
    if title.len() > MAX_TITLE || details.len() > MAX_DETAILS {
        return Err("The title or the details are too long.".into());
    }
    if !session.feedback_offered() {
        return Err("This server does not pass on feedback.".into());
    }
    let feedback = Feedback {
        kind,
        title: title.into(),
        details: details.into(),
        place: "Command line".into(),
        version: crate::app::OWN_VERSION.unwrap_or_default().into(),
        platform: crate::worker::platform(),
        picture: Vec::new(),
    };
    let answer = session.send_feedback(&feedback).map_err(failed("Sending it"))?;
    let number = crate::worker::feedback_words(answer)?;
    Ok(if number.is_empty() { "It is sent.".into() } else { format!("It is sent. Its number is {}.", printable(&number)) })
}

/// `reports [close|delete <number>]`: what people reported, for a moderator, who can close a report or delete the message.
fn reports(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    let handle = match rest.split_once(' ') {
        None if rest.is_empty() => None,
        Some((what @ ("close" | "delete"), number)) => {
            let number = number.trim().parse::<u64>().map_err(|_| "The number of a report is a whole number.")?;
            Some((if what == "close" { Handle::Close } else { Handle::Delete }, number))
        }
        _ => return Err("reports, reports close <number> or reports delete <number>".into()),
    };
    if !session.reports_offered() {
        return Err(NO_REPORTS.into());
    }
    let reports = session.reports(handle).map_err(failed("The reports"))?;
    let clock = Some(crate::local_clock::clock());
    let line = |report: &Report| {
        let place = if report.room.is_empty() { "a direct message".to_owned() } else { printable(&report.room) };
        let text = [&report.author, &report.reporter, &report.reason, &report.text].map(|text| printable(&text.replace('\n', " ")));
        let [author, reporter, reason, said] = text;
        let gone = if report.deletable { "" } else { " (deleted, or in an archive)" };
        let at = crewcraft_desktop_ui::shown_time(clock, report.reported_ms);
        format!("{} {author} in {place}{gone}: {said}\n  {at} {reporter}: {reason}", report.number)
    };
    let mut lines: Vec<String> = reports.listed.iter().map(line).collect();
    lines.push(format!("Open reports: {}", reports.open));
    Ok(lines.join("\n"))
}

/// `seen`: how far each other person has read in the room.
fn seen(session: &mut SignedInSession, room: &str) -> Result<String, String> {
    if !session.receipts_offered() {
        return Err(NO_RECEIPTS.into());
    }
    let receipts = session.receipts(room, None).map_err(failed("Asking who has read this"))?;
    if !receipts.on {
        return Err("Your read receipts are off, so you do not see those of others either: receipts on.".into());
    }
    let line = |(person, cursor): &(String, u64)| match cursor {
        0 => format!("{} has read nothing yet", printable(person)),
        cursor => format!("{} has read up to {cursor}", printable(person)),
    };
    let lines: Vec<_> = receipts.people.iter().map(line).collect();
    Ok(if lines.is_empty() { "Nobody here shows it, or the room has too many people.".into() } else { lines.join("\n") })
}

/// `receipts [on|off]`: whether the person shows others what they read, and sees what others did.
fn receipts(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    let set = match rest {
        "" => None,
        "on" => Some(true),
        "off" => Some(false),
        _ => return Err("receipts, receipts on or receipts off".into()),
    };
    if !session.receipts_offered() {
        return Err(NO_RECEIPTS.into());
    }
    let on = session.receipts("", set).map_err(failed("Your read receipts"))?.on;
    Ok(if on {
        "Read receipts are on: others see what you read, and you see what they did."
    } else {
        "Read receipts are off, for you and for others."
    }
    .into())
}

/// `groups`: the groups of people a message in the room can mention, one a line (task T520).
fn groups(session: &mut SignedInSession, room: &str) -> Result<String, String> {
    if !session.groups_offered() {
        return Err("This server has no groups of people.".into());
    }
    let groups = session.list_groups(room).map_err(failed("Asking for the groups"))?;
    let line = |group: &Group| format!("@{}  {} in this room{}", group.name, group.here, if group.mine { ", you too" } else { "" });
    Ok(if groups.is_empty() { "No group has people in this room.".into() } else { groups.iter().map(line).collect::<Vec<_>>().join("\n") })
}

/// `writing`: who writes a message in the room now.
fn writing(session: &mut SignedInSession, room: &str) -> Result<String, String> {
    if !session.writing_offered() {
        return Err("This server does not say who is writing.".into());
    }
    let people = session.writing(room, false).map_err(failed("Asking who is writing"))?;
    Ok(if people.is_empty() { "Nobody else is writing.".into() } else { format!("Writing now: {}", people.join(", ")) })
}

/// `status`: who is there; `status <what> [for <minutes>] [<message>]`: what the person shows from now on. Asking does not
/// make them there.
fn status(session: &mut SignedInSession, what: &str) -> Result<String, String> {
    if !session.presence_offered() {
        return Err("This server does not say who is there.".into());
    }
    if !what.is_empty() {
        let (word, rest) = what.split_once(' ').unwrap_or((what, ""));
        let choice = match word {
            "automatic" => Choice::Automatic,
            "available" => Choice::Available,
            "busy" => Choice::Busy,
            "dnd" => Choice::DoNotDisturb,
            "back-soon" => Choice::BeRightBack,
            "away" => Choice::Away,
            "offline" => Choice::Offline,
            _ => return Err("Say automatic, available, busy, dnd, back-soon, away or offline.".into()),
        };
        let timed = rest.trim().strip_prefix("for ").map(|rest| rest.split_once(' ').unwrap_or((rest, "")));
        let (minutes, message) = match timed.and_then(|(minutes, message)| Some((minutes.parse().ok()?, message))) {
            Some((0 | MAX_STATUS_MINUTES.., _)) => return Err("Say for how many minutes, up to a year.".into()),
            Some((minutes, message)) => (minutes, message),
            None => (0, rest),
        };
        if !valid_text(message.trim()) {
            return Err(format!("A message is one line of at most {MAX_STATUS_CHARS} characters."));
        }
        session.set_status(choice, message.trim(), minutes).map_err(failed("Setting the status"))?;
    }
    let Some((_, presence)) = session.here(NOT_HERE, 0).map_err(failed("Asking who is there"))? else { return Ok(String::new()) };
    let line = |state: &str, shown: &Shown| {
        let text = if shown.text.is_empty() { String::new() } else { format!(": {}", printable(&shown.text)) };
        let until = match shown.until_ms {
            0 => String::new(),
            until => format!(" (until {})", crewcraft_desktop_ui::shown_time(Some(crate::local_clock::clock()), until)),
        };
        format!("{state}{text}{until}")
    };
    let mut lines = vec![format!("You chose {}", line(crewcraft_desktop_ui::choice_words(presence.choice), &presence.own))];
    lines.extend(
        presence
            .people
            .iter()
            .map(|(person, shown)| format!("{}: {}", printable(person), line(crewcraft_desktop_ui::state_words(shown.state), shown))),
    );
    Ok(lines.join("\n"))
}

/// `out-of-office`: who is, and when the person is themself; `out-of-office [from <time>] until <time> [<message>]`: the person
/// is from then until then; `out-of-office off`: they are not. Times are those of this computer.
fn out_of_office(session: &mut SignedInSession, what: &str) -> Result<String, String> {
    if !session.absences_offered() {
        return Err("This server does not say who is out of office.".into());
    }
    let clock = crate::local_clock::clock();
    if what == "off" {
        session.set_absence(None).map_err(failed("Ending it"))?;
    } else if !what.is_empty() {
        let absence = read_absence(clock, what)?;
        if !valid_absence_text(&absence.text) {
            return Err(format!("A message is one line of at most {MAX_ABSENCE_CHARS} characters."));
        }
        if !absence.valid((clock.now_ms)()) {
            return Err("The end must be later than now and than the start, and within a year.".into());
        }
        session.set_absence(Some(absence)).map_err(failed("Setting it"))?;
    }
    let Some((_, presence)) = session.here(NOT_HERE, 0).map_err(failed("Asking who is out of office"))? else { return Ok(String::new()) };
    let line = |absence: &Absence| {
        let text = if absence.text.is_empty() { String::new() } else { format!(": {}", printable(&absence.text)) };
        format!("{}{text}", crewcraft_desktop_ui::away_words(Some(clock), absence))
    };
    let own = presence.absence.as_ref().map_or("You are not out of office.".to_owned(), |absence| {
        format!("You, from {}: {}", crewcraft_desktop_ui::dated_time(Some(clock), absence.from_ms), line(absence))
    });
    let others = presence.absent.iter().map(|(person, absence)| format!("{}: {}", printable(person), line(absence)));
    Ok(std::iter::once(own).chain(others).collect::<Vec<_>>().join("\n"))
}

/// `[from <time>] until <time> [<message>]`, where a time is `YYYY-MM-DD HH:MM`.
fn read_absence(clock: crewcraft_desktop_ui::Clock, what: &str) -> Result<Absence, String> {
    let time = |rest: &str| {
        let (day, rest) = rest.trim_start().split_once(' ')?;
        let (hour, rest) = rest.trim_start().split_once(' ').unwrap_or((rest.trim_start(), ""));
        Some((crewcraft_desktop_ui::read_start(Some(clock), &format!("{day} {hour}"))?, rest.trim().to_owned()))
    };
    let read = || {
        let (from_ms, rest) = match what.strip_prefix("from ") {
            Some(rest) => time(rest)?,
            None => ((clock.now_ms)(), what.to_owned()),
        };
        let (until_ms, text) = time(rest.strip_prefix("until ")?)?;
        Some(Absence { from_ms, until_ms, text })
    };
    read().ok_or_else(|| "Use out-of-office [from <YYYY-MM-DD HH:MM>] until <YYYY-MM-DD HH:MM> [<message>], or out-of-office off.".into())
}

/// `working-hours`: when the person and those around them work; `working-hours <days> <from> <until>`: the person works then, in
/// the time zone of this computer; `working-hours off`: they do not say when.
fn working_hours(session: &mut SignedInSession, what: &str) -> Result<String, String> {
    if !session.work_hours_offered() {
        return Err("This server does not keep when people work.".into());
    }
    let clock = crate::local_clock::clock();
    if !what.is_empty() {
        let hours = if what == "off" { None } else { Some(read_hours(crewcraft_desktop_ui::offset_here(clock), what)?) };
        session.give_work_hours(hours).map_err(failed("Setting them"))?;
    }
    let Some((_, all)) = session.work_hours(0).map_err(failed("Asking when people work"))? else { return Ok(String::new()) };
    let words = |hours: &Hours| crewcraft_desktop_ui::hours_words(Some(clock), hours);
    let own = all.own.as_ref().map_or("You do not say when you work.".to_owned(), |hours| format!("You: {}", words(hours)));
    let others = all.people.iter().map(|(person, hours)| {
        let now = if crewcraft_desktop_ui::works_next(hours, (clock.now_ms)()).is_none() { "" } else { ". Not working now" };
        format!("{}: {}{now}", printable(person), words(hours))
    });
    Ok(std::iter::once(own).chain(others).collect::<Vec<_>>().join("\n"))
}

fn ask_directory(session: &mut SignedInSession, ask: DirectoryAsk) -> Result<Option<DirectoryAnswer>, String> {
    if !session.directory_offered() {
        return Err("This server has no directory of its people.".into());
    }
    session.directory(ask.clone()).map_err(|error| match error {
        LabError::Chat(ChatError::Rejected(code)) => crate::worker::directory_refusal(code, &ask).to_owned(),
        error => failed("Asking the directory")(error),
    })
}

fn person_line(entry: &Person) -> String {
    let work = crewcraft_desktop_ui::work_words(&entry.details);
    let work = if work.is_empty() { work } else { format!(": {work}") };
    printable(&format!("{}{work}", crewcraft_desktop_ui::person_words(entry)))
}

/// `people`: the people of the server; `people <words>`: those with every word in their name, address, title, department or
/// location.
fn people(session: &mut SignedInSession, query: &str) -> Result<String, String> {
    let Some(DirectoryAnswer::Found { people, more }) = ask_directory(session, DirectoryAsk::Find { query: query.to_owned() })? else {
        return Ok(String::new());
    };
    let mut lines: Vec<String> = people.iter().map(person_line).collect();
    if people.is_empty() {
        lines.push("Nobody matches.".into());
    } else if more {
        lines.push("There are more: add words to find others.".into());
    }
    Ok(lines.join("\n"))
}

/// `card`: the person's own card; `card <address>`: that person's; `card <field> <text>`: the person's own `field` is that from
/// now on, `none` for nothing.
fn card(session: &mut SignedInSession, what: &str) -> Result<String, String> {
    let (word, text) = what.split_once(' ').unwrap_or((what, ""));
    let field = Field::from_word(word);
    if field.is_some() && text.trim().is_empty() {
        return Err(format!("Use card {word} <text>, or card {word} none."));
    }
    let address = if field.is_some() { String::new() } else { what.to_lowercase() };
    let read = |session: &mut SignedInSession| match ask_directory(session, DirectoryAsk::Card { address: address.clone() })? {
        Some(DirectoryAnswer::Card(card)) => Ok(*card),
        _ => Err("The server did not answer with a card.".to_owned()),
    };
    let mut card = read(session)?;
    if let Some(field) = field {
        if card.is_fixed(field) {
            return Err(format!("The administrator gave your {word}, so you cannot change it."));
        }
        card.person.details.set(field, if text.trim() == "none" { "" } else { text.trim() });
        ask_directory(session, DirectoryAsk::Give { details: card.person.details })?;
        card = read(session)?;
    }
    Ok(card_text(&card))
}

fn card_text(card: &Card) -> String {
    let mut lines = vec![card.person.address.clone()];
    for field in Field::ALL {
        let text = card.person.details.get(field);
        if !text.is_empty() && field != Field::Manager {
            lines.push(format!("{}: {text}{}", field.word(), if card.is_fixed(field) { " (given by the administrator)" } else { "" }));
        }
    }
    lines.extend(card.manager.iter().map(|manager| format!("reports to: {}", person_line(manager))));
    lines.extend(card.reports.iter().map(|entry| format!("reports to them: {}", person_line(entry))));
    if card.more {
        lines.push("More people report to them.".into());
    }
    lines.iter().map(|line| printable(line)).collect::<Vec<_>>().join("\n")
}

/// `<days> <from> <until>`, such as `mon-fri 08:00 17:00` or `mon,wed,sat-sun 22:00 6:00`.
fn read_hours(offset: i16, what: &str) -> Result<Hours, String> {
    const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    let day = |name: &str| DAYS.iter().position(|day| name.eq_ignore_ascii_case(day));
    let read = || {
        let [days, from, to] = what.split_whitespace().collect::<Vec<_>>().try_into().ok()?;
        let mut on = 0;
        for part in str::split(days, ',') {
            let (first, last) = part.split_once('-').unwrap_or((part, part));
            let (first, last) = (day(first)?, day(last)?);
            // `sat-mon` goes past the end of the week.
            (0..=(last + 7 - first) % 7).for_each(|days| on |= 1 << ((first + days) % 7));
        }
        let hours =
            Hours { days: on, from: crewcraft_desktop_ui::quiet::parse_time(from)?, to: crewcraft_desktop_ui::quiet::parse_time(to)?, offset };
        hours.valid().then_some(hours)
    };
    read().ok_or_else(|| "Use working-hours <days> <HH:MM> <HH:MM>, such as mon-fri 08:00 17:00, or working-hours off.".into())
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
            let label = label(session, &call.room);
            let words = crewcraft_desktop_ui::call_words(call, session.email(), &label);
            format!("{label}: {} ({})", printable(&words), crewcraft_desktop_ui::call_when(clock, call))
        })
        .collect();
    lines.extend(older.then(|| "There are older ones.".to_owned()));
    Ok(lines.join("\n"))
}

/// `search <words>`: the newest messages with these words in all the person's rooms; `--active`, `--archive` or `--here` in
/// some of them, and `--every` not only the newest.
fn search(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    if !session.finds() {
        return Err("This server does not search page after page.".into());
    }
    let (mut ask, mut every, mut words) = (Ask::default(), false, rest);
    while let Some((option, after)) = words.starts_with("--").then(|| words.split_once(' ').unwrap_or((words, ""))) {
        match option {
            "--active" => ask.scope = Scope::Active,
            "--archive" => ask.scope = Scope::Archive,
            "--here" => ask.room = Some(room.to_owned()),
            "--every" => every = true,
            _ => return Err("Use search [--active|--archive|--here] [--every] <words>.".into()),
        }
        words = after.trim_start();
    }
    if words.is_empty() {
        return Err("Use search [--active|--archive|--here] [--every] <words>.".into());
    }
    ask.query = words.to_owned();
    // The room list says what the rooms are called.
    session.list_rooms().map_err(failed("Listing the rooms"))?;
    let clock = Some(crate::local_clock::clock());
    let mut lines = Vec::new();
    loop {
        let (found, more) = session.find(ask.clone()).map_err(failed("The search"))?;
        ask.after = found.last().map(|message| message.place.clone());
        lines.extend(found.iter().map(|message| {
            let place = &message.place;
            let when = if place.sent_ms == 0 { String::new() } else { format!(", {}", crewcraft_desktop_ui::shown_time(clock, place.sent_ms)) };
            let (label, author, text) = (label(session, &place.room), printable(&message.author), printable(&message.snippet));
            format!("{label} [{}] {author}{when}: {text}", place.cursor)
        }));
        if !(more && every && ask.after.is_some()) {
            lines.extend(more.then(|| "There are older ones.".to_owned()));
            return Ok(if lines.is_empty() { "No messages match.".into() } else { lines.join("\n") });
        }
    }
}

const NO_LOOKING: &str = "This server does not let moderators look into rooms.";

/// `every-room [<words>]`: for a moderator, the rooms of the server that have the words in their name or in the address of
/// one of their people. The server's audit log says who listed them.
fn every_room(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    use crewcraft_proto::look_into::{Ask, Page};
    if !session.looks_into() {
        return Err(NO_LOOKING.into());
    }
    let clock = Some(crate::local_clock::clock());
    let (mut lines, mut after) = (Vec::new(), None);
    loop {
        let ask = Ask::Rooms { words: rest.to_owned(), after: after.take() };
        let (Page::Rooms(rooms), more) = session.look_into(ask).map_err(failed("Listing the rooms"))? else { return Err(NO_LOOKING.into()) };
        after = rooms.last().map(|room| room.place.clone());
        lines.extend(rooms.iter().map(|room| {
            let called = if room.people.is_empty() { room.name.clone() } else { format!("direct message of {}", room.people.join(" and ")) };
            let archive = if room.archive { ", archive" } else { "" };
            let last =
                if room.place.last_ms == 0 { String::new() } else { format!(", {}", crewcraft_desktop_ui::shown_time(clock, room.place.last_ms)) };
            format!("{}: {}, {} people{archive}{last}", room.place.room, printable(&called), room.members)
        }));
        if !more || after.is_none() {
            return Ok(if lines.is_empty() { "No rooms.".into() } else { lines.join("\n") });
        }
    }
}

/// `look <room> [<cursor>]`: for a moderator, the newest messages of any room, or those before the cursor. The room goes by
/// its short name, as `every-room` shows it. The server's audit log says who read what.
fn look(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    use crewcraft_proto::look_into::{Ask, Page};
    let (room, before) = rest.split_once(' ').unwrap_or((rest, "0"));
    let before = before.trim().parse::<u64>().ok().filter(|_| !room.is_empty()).ok_or("Use look <room> [<cursor>].")?;
    if !session.looks_into() {
        return Err(NO_LOOKING.into());
    }
    let ask = Ask::Messages { room: room.to_owned(), before };
    let (Page::Messages(messages), more) = session.look_into(ask).map_err(failed("Reading the room"))? else { return Err(NO_LOOKING.into()) };
    let clock = Some(crate::local_clock::clock());
    let line = |message: &crewcraft_proto::look_into::SomeMessage| {
        let when = if message.sent_ms == 0 { String::new() } else { format!(", {}", crewcraft_desktop_ui::shown_time(clock, message.sent_ms)) };
        let text = message.text.lines().map(printable).collect::<Vec<_>>().join("\n  ");
        format!("[{}] {}{when}: {text}", message.cursor, printable(&message.author))
    };
    let older = messages.last().filter(|_| more).map(|oldest| format!("There are older ones: look {room} {}", oldest.cursor));
    let lines: Vec<String> = older.into_iter().chain(messages.iter().rev().map(line)).collect();
    Ok(if lines.is_empty() { "No messages.".into() } else { lines.join("\n") })
}

/// `files [<words>]`: the newest files in all the person's rooms, or those whose name, room or sender has the words;
/// `--images`, `--documents` or `--here` for some of them, and `--every` not only the newest.
fn files(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    use crewcraft_proto::file_pages::{Ask, Kind};
    if !session.pages_files() {
        return Err("This server does not list files page after page.".into());
    }
    let (mut ask, mut every, mut words) = (Ask::default(), false, rest);
    while let Some((option, after)) = words.starts_with("--").then(|| words.split_once(' ').unwrap_or((words, ""))) {
        match option {
            "--images" => ask.kind = Kind::Images,
            "--documents" => ask.kind = Kind::Documents,
            "--here" => ask.room = Some(room.to_owned()),
            "--every" => every = true,
            _ => return Err("Use files [--images|--documents] [--here] [--every] [<words>].".into()),
        }
        words = after.trim_start();
    }
    ask.text = words.to_owned();
    // The room list says what the rooms are called.
    session.list_rooms().map_err(failed("Listing the rooms"))?;
    let clock = Some(crate::local_clock::clock());
    let mut lines = Vec::new();
    loop {
        let (files, more) = session.find_files(ask.clone()).map_err(failed("Listing the files"))?;
        ask.after = files.last().map(|file| file.place.clone());
        lines.extend(files.iter().map(|file| {
            let message = &file.place.message;
            let when = if message.sent_ms == 0 { String::new() } else { format!(", {}", crewcraft_desktop_ui::shown_time(clock, message.sent_ms)) };
            let (label, sender, name) = (label(session, &message.room), printable(&file.sender), printable(&file.name));
            format!("{label} [{}] {sender}{when}: {name} ({})", message.cursor, crewcraft_desktop_ui::short_size(file.size))
        }));
        if !(more && every && ask.after.is_some()) {
            lines.extend(more.then(|| "There are older ones.".to_owned()));
            return Ok(if lines.is_empty() { "No files.".into() } else { lines.join("\n") });
        }
    }
}

/// What a room is called, once the room list was read: a direct message by its person.
pub(crate) fn label(session: &SignedInSession, room: &str) -> String {
    let person = session.direct_people().get(room).map(String::as_str).filter(|person| !person.is_empty());
    printable(person.or_else(|| session.room_details().get(room).map(|(name, _)| name.as_str())).unwrap_or(room))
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
