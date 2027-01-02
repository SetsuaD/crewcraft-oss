//! The commands of the command-line chat about meetings (task T531): the week's meetings in all the person's rooms,
//! schedule, change and cancel one, save one as a calendar file (T532), tell who came to one (T557), read and write its notes
//! (T558), choose who will present in one (T566), schedule, change and cancel those that repeat (T569), and the lobby of a meeting with guests. `main.rs` reads the line and prints the answer; here each
//! runs on a signed-in session, so a test can drive it. Joining a meeting is `crewcraft lab call` (`call_command`).
//!
//! A meeting is named as `meetings` shows it, `<number>.<version>`: a change of a meeting that somebody changed since is
//! refused, as in the window.

use std::path::Path;

use crewcraft_client_core::calendar::week_here;
use crewcraft_client_core::invitation::link::JoinLink;
use crewcraft_client_core::invitation::{Person, file_name, is_address, mail_name};
use crewcraft_desktop_ui::free_times::{look_between, offers};
use crewcraft_desktop_ui::later::{every_words, repeat};
use crewcraft_desktop_ui::meeting_answers::{by_time, counts, propose_words, words};
use crewcraft_desktop_ui::meeting_series::{moved, planned};
use crewcraft_desktop_ui::{attendance_file_name, attendance_words, attended_name, attended_words, dated_time, read_start};
use crewcraft_proto::answers::{Answer, AnswerAct, Answered, Proposal};
use crewcraft_proto::call_acts::CallAct;
use crewcraft_proto::call_roles::{EVERYTHING, in_words};
use crewcraft_proto::free_times::TimesAsk;
use crewcraft_proto::guest::{GuestDecision, GuestLobby, GuestMeetingChange, GuestMeetingDraft, GuestReply, GuestState};
use crewcraft_proto::later::Every;
use crewcraft_proto::meeting::{Audience, MAX_DURATION, Meeting, MeetingPage, MeetingState};
use crewcraft_proto::message::MAX_BODY;
use crewcraft_proto::series::{About, Occurrence, SeriesAct};
use crewcraft_ui_model::notes::merge;

use crate::call_command;
use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::local_clock::clock;
use crate::meeting_file;
use crate::room_commands::{every_until, printable};
use crate::signed_in::{E_CONFLICT, MeetingSave, SignedInSession};
use crate::venue_commands;
use crate::worker::{
    NO_ANSWERS, NO_FREE_TIMES, answers_refusal, downloads_path, free_times_refusal, guest_refusal, meeting_refusal, notes_refusal, path_in,
    proposal_refusal, roles_refusal,
};

/// The commands, for the chat's help.
pub const COMMANDS: &str = "meetings [<weeks from this one>], meeting new <YYYY-MM-DD HH:MM> <minutes> <title> [| <agenda>], meeting change \
                            <number.version> <YYYY-MM-DD HH:MM> <minutes> <title> [| <agenda>], meeting cancel <number.version>, meeting every <day|weekday|week|2weeks|month> \
                            [until <YYYY-MM-DD>] <YYYY-MM-DD HH:MM> <minutes> <title> [| <agenda>], meeting change-following <number.version> \
                            <YYYY-MM-DD HH:MM> <minutes> <title> [| <agenda>], meeting cancel-following <number.version>, meeting repeat-following <number.version> <day|weekday|week|2weeks|month> \
                            [until <YYYY-MM-DD>] <YYYY-MM-DD HH:MM> <minutes> <title> [| <agenda>], meeting answers <number.version>, meeting answer <number.version> \
                            <yes|maybe|no|none>, meeting answer-following <number.version> <yes|maybe|no|none>, meeting propose <number.version> <YYYY-MM-DD HH:MM|none>, meeting places [add <name> [| <seats>]|change <number> <name> [| <seats>]|remove <number>], meeting place <number.version> [<place>|none], meeting place-following <number.version> [<place>|none], meeting times <minutes> [<YYYY-MM-DD>], meeting file <number.version> \
                            [<weeks from this one> [<folder>]], meeting file-following <number.version> \
                            [<weeks from this one> [<folder>]], meeting attendance <number.version> [file [<folder>]], meeting notes \
                            <number.version> [add <text>|from <file>], meeting roles <number.version> [only presenters [speak] [show] \
                            [share]|everybody|present <person>|present no more <person>], meeting guests \
                            <YYYY-MM-DD HH:MM> <minutes> <days the link works> <your name for guests> | <title> [| <agenda>], meeting invite <link> \
                            [<weeks from this one>] [<address>,<address>] [| <message> [| <folder>]], lobby <meeting> \
                            [admit|decline|remove <guest>|on|off|close]";
type FileAct = fn(&mut SignedInSession, &str, &str) -> Result<String, String>;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const NO_PROPOSALS: &str = "This server takes no other times for a meeting.";
const NO_MEETINGS: &str = "This server does not offer meetings.";
/// How often notes are saved again when somebody else was faster.
const SAVES: usize = 5;
const NO_ATTENDANCE: &str = "This server does not tell who came to a meeting.";
const NO_NOTES: &str = "This server does not keep notes for meetings.";
const NO_ROLES: &str = "This server does not let anybody choose beforehand who may do what in a meeting.";
const NO_SERIES: &str = "Meetings cannot repeat on this server.";
const NO_PLANS: &str = "This server cannot change how often meetings repeat. Cancel those to come and make new ones.";
const NO_GUESTS: &str = "This server does not offer meetings with guests.";

/// Run `command` for `room` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, room: &str, command: &str) -> Option<Result<String, String>> {
    let (word, rest) = command.split_once(' ').unwrap_or((command, ""));
    let act = match word {
        "meetings" => list,
        "meeting" => meeting,
        "lobby" => lobby,
        _ => return None,
    };
    Some(if session.meetings() { act(session, room, rest.trim()) } else { Err(NO_MEETINGS.into()) })
}

/// `meeting file <number>.<version> [<weeks> [<folder>]]`: a meeting of that week as a calendar file, in Downloads or another
/// folder. `meeting file-following`, with the same after it: also those after it in its series. `meeting invite <link> …`: an email that invites guests. `server` is the server's DNS name. `None` for any other
/// command.
pub fn run_file(session: &mut SignedInSession, server: &str, command: &str) -> Option<Result<String, String>> {
    let acts: [(&str, FileAct); 3] = [
        ("meeting file", |session, server, rest| file(session, server, rest, false)),
        ("meeting file-following", |session, server, rest| file(session, server, rest, true)),
        ("meeting invite", invite),
    ];
    let after = |name| command.strip_prefix(name).filter(|rest| rest.is_empty() || rest.starts_with(' '));
    let (act, rest) = acts.into_iter().find_map(|(name, act)| Some((act, after(name)?)))?;
    Some(if session.meetings() { act(session, server, rest) } else { Err(NO_MEETINGS.into()) })
}

fn file(session: &mut SignedInSession, server: &str, rest: &str, following: bool) -> Result<String, String> {
    let (name, rest) = word(rest);
    let named = named(name)?;
    let (weeks, folder) = word(rest);
    let page = week(session, weeks)?;
    let meeting = page.meetings.iter().find(|meeting| (meeting.id, meeting.version) == named);
    let meeting = meeting.ok_or("That meeting is not in that week, or it was changed. See meetings, and after the number say which week.")?;
    if meeting.state == MeetingState::Cancelled {
        return Err("That meeting is cancelled.".into());
    }
    let (folder, name) = (folder.trim(), file_name(&meeting.title));
    let to = if folder.is_empty() { downloads_path(&name) } else { path_in(Path::new(folder), &name) };
    let all = if following {
        if !session.series_offered() {
            return Err(NO_SERIES.into());
        }
        meeting_file::of_series(session, meeting.id).map_err(|error| failed(error, meeting_refusal))?
    } else {
        vec![meeting.clone()]
    };
    let saved = meeting_file::write_all(Some(session), &all, &meeting.room, server, to)
        .map_err(|error| format!("The file could not be written ({error})."))?;
    Ok(format!("Saved {}. It does not change when the meeting does.", printable(&saved.display().to_string())))
}

/// `meeting invite <link> [<weeks>] [<address>,…] [| <message> [| <folder>]]`: an email for the person's own mail program, in
/// Downloads or another folder. The link is as `meeting guests` said it.
fn invite(session: &mut SignedInSession, server: &str, rest: &str) -> Result<String, String> {
    let mut parts = rest.splitn(3, '|');
    let (link, mut about) = word(parts.next().unwrap_or_default());
    let (message, folder) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default().trim());
    let link = JoinLink::parse(link).map_err(|_| "Write the link that meeting guests gave you, then to whom.")?;
    let mut weeks = "";
    if let (first, rest) = word(about)
        && first.parse::<i32>().is_ok()
    {
        (weeks, about) = (first, rest);
    }
    let mut guests = Vec::new();
    for address in about.split([',', ' ']).filter(|address| !address.is_empty()) {
        if !is_address(address) {
            return Err(format!("{} is not an email address.", printable(address)));
        }
        guests.push(Person { name: String::new(), email: address.to_owned() });
    }
    let page = week(session, weeks)?;
    let meeting = page.meetings.into_iter().find(|meeting| Some(meeting.id) == link.meeting() && meeting.state != MeetingState::Cancelled);
    let meeting =
        meeting.ok_or("The meeting of that link is not in that week, or it is cancelled. After the link say which week, as for meetings.")?;
    let organizer = Person { name: String::new(), email: session.email().to_owned() };
    let mut invitation = meeting_file::invitation(meeting, organizer, server, &link);
    (invitation.guests, invitation.message) = (guests, message.trim().to_owned());
    let name = mail_name(&invitation.meeting.title);
    let to = if folder.is_empty() { downloads_path(&name) } else { path_in(Path::new(folder), &name) };
    let saved = meeting_file::write_invitation(&invitation, to).map_err(|error| format!("The file could not be written ({error})."))?;
    Ok(format!("Saved {}. Open it in your mail program, look at it, and send it.", printable(&saved.display().to_string())))
}

fn failed(error: LabError, refusal: fn(u16) -> &'static str) -> String {
    match error {
        LabError::Chat(ChatError::Rejected(code)) => refusal(code).to_owned(),
        // What is too long, or empty, is not even sent.
        LabError::Chat(ChatError::Request(_)) => refusal(4).to_owned(),
        LabError::Chat(ChatError::Unsupported) => NO_GUESTS.to_owned(),
        error => format!("The meeting failed ({error:?})."),
    }
}

/// `meetings [<weeks>]`: the meetings of a week, Monday to Sunday, in all rooms.
fn list(session: &mut SignedInSession, _room: &str, rest: &str) -> Result<String, String> {
    let page = week(session, rest)?;
    let repeated = match (page.meetings.first(), page.meetings.last()) {
        // Those of the page, which are in order of their start.
        (Some(first), Some(last)) if session.series_offered() => {
            let act = SeriesAct::Between { from_ms: first.start_ms, to_ms: last.start_ms + 1 };
            session.meeting_series(act).map_err(|error| failed(error, meeting_refusal))?
        }
        _ => Vec::new(),
    };
    let said = match (page.meetings.first(), page.meetings.last()) {
        (Some(first), Some(last)) if session.answers_offered() => {
            let act = AnswerAct::Between { from_ms: first.start_ms, to_ms: last.start_ms + 1 };
            session.meeting_answers(act).map_err(|error| failed(error, answers_refusal))?
        }
        _ => Answered::Tallies(Vec::new()),
    };
    let proposed = match (page.meetings.first(), page.meetings.last()) {
        (Some(first), Some(last)) if session.proposed_times_offered() => {
            proposals(session, AnswerAct::ProposedBetween { from_ms: first.start_ms, to_ms: last.start_ms + 1 })?.0
        }
        _ => Vec::new(),
    };
    let venues = venue_commands::names_of(session, page.meetings.iter().map(|one| one.id).collect());
    let venues = venues.map_err(|error| failed(error, meeting_refusal))?;
    let line = |meeting: &Meeting| {
        let place = venues.get(&meeting.id).map(|name| format!("\n  Place: {}", printable(name))).unwrap_or_default();
        let every = repeated.iter().find(|one| one.meeting == meeting.id);
        let Answered::Tallies(said) = &said else { return shown(meeting, None) + &place };
        let answers = said.iter().find(|one| one.meeting == meeting.id && meeting.state != MeetingState::Cancelled);
        let answers = answers.map(|one| format!("\n  {}. {}", words(one.mine), counts(one)));
        let other = propose_words(proposed.iter().filter(|one| one.meeting == meeting.id).count());
        let other = if other.is_empty() { other } else { format!(" {other}") };
        shown(meeting, every.map(|one| one.every)) + &place + answers.unwrap_or_default().trim_end() + &other
    };
    let mut lines: Vec<_> = page.meetings.iter().map(line).collect();
    if lines.is_empty() {
        lines.push("No meetings that week.".to_owned());
    }
    if page.more {
        lines.push("There are more, which are not shown.".to_owned());
    }
    Ok(lines.join("\n"))
}

/// The meetings of the week that is `weeks` from this one; of this one when it is empty.
fn week(session: &mut SignedInSession, weeks: &str) -> Result<MeetingPage, String> {
    const USE: &str = "Use meetings, or meetings and how many weeks from this one, such as 1 or -1.";
    let weeks = if weeks.is_empty() { 0 } else { weeks.parse().map_err(|_| USE)? };
    let clock = clock();
    let (from_ms, to_ms) = week_here((clock.now_ms)(), clock.offset_seconds, weeks).ok_or(USE)?;
    session.meeting_list(from_ms, to_ms).map_err(|error| failed(error, meeting_refusal))
}

/// `12.1 2026-12-30 14:00, 30 min, every week, plans: Budget (ana@example.org, with guests)`, and the agenda below it.
fn shown(meeting: &Meeting, every: Option<Every>) -> String {
    let every = every.map(|every| format!(", {}", every_words(every).to_lowercase())).unwrap_or_default();
    let guests = if meeting.audience == Audience::Guests { ", with guests" } else { "" };
    let state = match meeting.state {
        MeetingState::Scheduled => "",
        MeetingState::InProgress => ", in progress",
        MeetingState::Held => ", held",
        MeetingState::Cancelled => ", cancelled",
    };
    let Meeting { id, version, duration, .. } = meeting;
    let (start, room, title) = (dated_time(Some(clock()), meeting.start_ms), printable(&meeting.room), printable(&meeting.title));
    let mut text = format!("{id}.{version} {start}, {duration} min{every}, {room}: {title} ({}{guests}{state})", printable(&meeting.owner));
    for line in meeting.agenda.lines() {
        text = format!("{text}\n  {}", printable(line));
    }
    text
}

/// The next word of `rest`, and what is after it.
fn word(rest: &str) -> (&str, &str) {
    let rest = rest.trim_start();
    rest.split_once(' ').unwrap_or((rest, ""))
}

/// A start in this computer's time zone and a length in minutes, and what is after them.
fn when(rest: &str) -> Result<(u64, u16, &str), String> {
    let (date, rest) = word(rest);
    let (time, rest) = word(rest);
    let start = read_start(Some(clock()), &format!("{date} {time}")).ok_or("Write the start as YYYY-MM-DD HH:MM, in your own time.")?;
    let (minutes, rest) = word(rest);
    let minutes = minutes.parse().map_err(|_| "After the start comes how many minutes the meeting lasts.")?;
    Ok((start, minutes, rest))
}

/// `<title> [| <agenda>]`
fn about(rest: &str) -> (String, String) {
    let (title, agenda) = rest.split_once('|').unwrap_or((rest, ""));
    (title.trim().to_owned(), agenda.trim().to_owned())
}

/// `<number>.<version>`, as `meetings` shows a meeting.
fn named(name: &str) -> Result<(u64, u64), String> {
    let name = name.split_once('.').and_then(|(meeting, version)| Some((meeting.parse().ok()?, version.parse().ok()?)));
    name.filter(|(meeting, _)| *meeting != 0).ok_or_else(|| "Name the meeting as meetings shows it, such as 12.1.".to_owned())
}

fn meeting(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    let (what, rest) = word(rest);
    let ((id, version), rest) = match what {
        "new" => ((0, 0), rest),
        "change" => {
            let (name, rest) = word(rest);
            (named(name)?, rest)
        }
        "cancel" => {
            let (id, version) = named(rest.trim())?;
            session.meeting_cancel(room, id, version).map_err(|error| failed(error, meeting_refusal))?;
            return Ok("The meeting is cancelled.".into());
        }
        "every" => return repeated(session, room, rest),
        "change-following" => return change_following(session, rest),
        "cancel-following" => return cancel_following(session, rest),
        "repeat-following" => return repeat_following(session, rest),
        "answers" => return answers(session, rest),
        "times" => return times(session, room, rest),
        "answer" => return answer(session, rest, false),
        "propose" => return propose(session, rest),
        "places" => return venue_commands::places(session, rest),
        "place" | "place-following" => {
            let (name, which) = word(rest);
            let (id, _) = named(name)?;
            let meetings = if what == "place" { vec![id] } else { following(session, id)?.iter().map(|one| one.meeting).collect() };
            return venue_commands::place(session, meetings, which);
        }
        "answer-following" => return answer(session, rest, true),
        "guests" => return with_guests(session, room, rest),
        "attendance" => return attendance(session, rest),
        "notes" => return notes(session, rest),
        "roles" => return roles(session, rest),
        _ => return Err(format!("Use {COMMANDS}.")),
    };
    let (start_ms, duration, rest) = when(rest)?;
    let (title, agenda) = about(rest);
    let save = MeetingSave { room: room.to_owned(), meeting: id, version, start_ms, duration, title, agenda };
    let saved = session.meeting_save(save).map_err(|error| failed(error, meeting_refusal))?;
    Ok(shown(&saved, None))
}

/// `meeting every <how often> [until <day>] <start> <minutes> <title> [| <agenda>]`: a meeting at each of these times.
fn repeated(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    let (every, last_day, rest) =
        every_until(rest).ok_or("Say how often: day, weekday, week, 2weeks or month. Then until and a day, if you want.")?;
    let (start_ms, duration, rest) = when(rest)?;
    let (title, agenda) = about(rest);
    if !session.series_offered() {
        return Err(NO_SERIES.into());
    }
    let times = repeat(clock(), start_ms, every, &last_day)?.times;
    let starts = std::iter::once(start_ms).chain(times).collect();
    let act = SeriesAct::Make { room: room.to_owned(), every, about: About { duration, title, agenda }, starts };
    let made = session.meeting_series(act).map_err(|error| failed(error, meeting_refusal))?;
    let ends = [made.first(), made.last()].map(|one| one.map_or_else(String::new, |one| dated_time(Some(clock()), one.start_ms)));
    let first = made.first().map(|one| format!("{}.{}", one.meeting, one.version)).unwrap_or_default();
    Ok(format!("Scheduled {} meetings, the first {} as {first}, the last {}.", made.len(), ends[0], ends[1]))
}

/// The meetings of the series of `meeting`, from it on.
fn following(session: &mut SignedInSession, meeting: u64) -> Result<Vec<Occurrence>, String> {
    if !session.series_offered() {
        return Err(NO_SERIES.into());
    }
    let all = session.meeting_series(SeriesAct::From { meeting }).map_err(|error| failed(error, meeting_refusal))?;
    let found = all.iter().any(|one| one.meeting == meeting);
    if found { Ok(all) } else { Err("That meeting does not repeat, or it can no longer be changed.".into()) }
}

/// `meeting change-following <number>.<version> <start> <minutes> <title> [| <agenda>]`: a meeting and those after it in its
/// series. The others move by as much as it does.
fn change_following(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    let (name, rest) = word(rest);
    let named = named(name)?;
    let (start_ms, duration, rest) = when(rest)?;
    let (title, agenda) = about(rest);
    let meetings = moved(clock(), &following(session, named.0)?, named, start_ms).ok_or("The meetings after it cannot be moved to that time.")?;
    let act = SeriesAct::Change { about: About { duration, title, agenda }, meetings };
    let changed = session.meeting_series(act).map_err(|error| failed(error, meeting_refusal))?;
    Ok(format!("Changed {}.", counted(changed.len())))
}

/// `meeting repeat-following <number>.<version> <how often> [until <day>] <start> <minutes> <title> [| <agenda>]`: a meeting and
/// those after it go on that often until that day.
fn repeat_following(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    let (name, rest) = word(rest);
    let named = named(name)?;
    let (every, last_day, rest) =
        every_until(rest).ok_or("After the meeting say how often: day, weekday, week, 2weeks or month. Then until and a day, if you want.")?;
    let (start_ms, duration, rest) = when(rest)?;
    let (title, agenda) = about(rest);
    let all = following(session, named.0)?;
    if !session.series_plans_offered() {
        return Err(NO_PLANS.into());
    }
    let plan = planned(clock(), &all, named, start_ms, (every, &last_day))?;
    let (stay, cancelled, new) = (plan.stay.len(), plan.cancelled.len(), plan.starts.len());
    let act = plan.act(About { duration, title, agenda });
    session.meeting_series(act).map_err(|error| failed(error, meeting_refusal))?;
    Ok(format!("{stay} stay, {cancelled} cancelled, {new} new."))
}

/// `meeting cancel-following <number>.<version>`: a meeting and those after it in its series.
fn cancel_following(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    let (id, version) = named(rest.trim())?;
    let seen = |one: Occurrence| (one.meeting, if one.meeting == id { version } else { one.version });
    let meetings: Vec<_> = following(session, id)?.into_iter().map(seen).collect();
    let count = meetings.len();
    session.meeting_series(SeriesAct::Cancel { meetings }).map_err(|error| failed(error, meeting_refusal))?;
    Ok(format!("Cancelled {}.", counted(count)))
}

/// `meeting times <minutes> [<YYYY-MM-DD>]`: times for a meeting in this room in the week from today or that day on, the best
/// first, and who cannot come.
fn times(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    const USE: &str = "Use meeting times and how many minutes it lasts, then the first day as YYYY-MM-DD, if it is not today.";
    let (minutes, day) = word(rest);
    let minutes = minutes.parse().ok().filter(|minutes| (1..=MAX_DURATION).contains(minutes)).ok_or(USE)?;
    let clock = clock();
    let start_ms = if day.trim().is_empty() { 0 } else { read_start(Some(clock), &format!("{} 00:00", day.trim())).ok_or(USE)? };
    let (from_ms, to_ms) = look_between(clock, start_ms).ok_or(USE)?;
    if !session.free_times_offered() {
        return Err(NO_FREE_TIMES.into());
    }
    let ask = TimesAsk { room: room.to_owned(), besides: 0, from_ms, to_ms };
    let all = session.free_times(ask).map_err(|error| failed(error, free_times_refusal))?;
    let mut lines: Vec<_> = offers(clock, &all, (from_ms, to_ms), minutes).iter().map(|one| printable(&one.line(clock))).collect();
    if lines.is_empty() {
        lines.push("There is no time to offer in that week.".to_owned());
    }
    if all.more {
        lines.push("The room has more people, who were not looked at.".to_owned());
    }
    Ok(lines.join("\n"))
}

/// `meeting answers <number>.<version>`: who comes, a line for each answer.
fn answers(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    let (meeting, _) = named(rest.trim())?;
    if !session.answers_offered() {
        return Err(NO_ANSWERS.into());
    }
    let told = session.meeting_answers(AnswerAct::Of { meeting }).map_err(|error| failed(error, answers_refusal))?;
    let Answered::People { people, more, .. } = told else { return Err("The server did not say who comes.".into()) };
    let kinds = [(Some(Answer::Yes), "Yes"), (Some(Answer::Maybe), "Maybe"), (Some(Answer::No), "No"), (None, "No answer")];
    let those = kinds.map(|(answer, word)| (word, people.iter().filter(|(_, said)| *said == answer).map(|(person, _)| printable(person)).collect()));
    let mut lines: Vec<String> =
        those.into_iter().filter(|(_, those): &(_, Vec<_>)| !those.is_empty()).map(|(word, those)| format!("{word}: {}", those.join(", "))).collect();
    if more {
        lines.push("The room has more people, who are not shown.".to_owned());
    }
    if session.proposed_times_offered() {
        lines.extend(proposed_lines(session, AnswerAct::Proposed { meeting })?);
    }
    Ok(lines.join("\n"))
}

/// What `act` tells of other times for meetings, and whether there are more than it lists.
fn proposals(session: &mut SignedInSession, act: AnswerAct) -> Result<(Vec<Proposal>, bool), String> {
    match session.meeting_answers(act).map_err(|error| failed(error, proposal_refusal))? {
        Answered::Proposals { all, more } => Ok((all, more)),
        _ => Err("The server did not say which times are proposed.".into()),
    }
}

/// `Proposed 2026-12-30 14:00: bo@example.org, cy@example.org`, a line for each time.
fn proposed_lines(session: &mut SignedInSession, act: AnswerAct) -> Result<Vec<String>, String> {
    let (all, more) = proposals(session, act)?;
    let clock = Some(clock());
    let by_time = by_time(&all).into_iter();
    let mut lines: Vec<_> = by_time.map(|(at, who)| format!("Proposed {}: {}", dated_time(clock, at), printable(&who.join(", ")))).collect();
    if more {
        lines.push("More people propose a time, who are not shown.".to_owned());
    }
    Ok(lines)
}

/// `meeting propose <number>.<version> <start>`, or `none`: propose another time for a meeting, or take that back.
fn propose(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    let (name, rest) = word(rest);
    let (meeting, _) = named(name)?;
    let start_ms = match rest.trim() {
        "none" => None,
        start => Some(read_start(Some(clock()), start).ok_or("After the meeting's number comes a time such as 2026-12-30 14:00, or none.")?),
    };
    if !session.proposed_times_offered() {
        return Err(NO_PROPOSALS.into());
    }
    let lines = proposed_lines(session, AnswerAct::Propose { meeting, start_ms })?;
    Ok(if lines.is_empty() { "No other time is proposed.".to_owned() } else { lines.join("\n") })
}

/// `meeting answer <number>.<version> <yes|maybe|no|none>`: whether the person comes; `following`: also to those after it.
fn answer(session: &mut SignedInSession, rest: &str, following_too: bool) -> Result<String, String> {
    let (name, rest) = word(rest);
    let (id, _) = named(name)?;
    let answer = match rest.trim() {
        "yes" => Some(Answer::Yes),
        "maybe" => Some(Answer::Maybe),
        "no" => Some(Answer::No),
        "none" => None,
        _ => return Err("After the meeting's number comes yes, maybe, no or none.".into()),
    };
    if !session.answers_offered() {
        return Err(NO_ANSWERS.into());
    }
    let meetings = if following_too { following(session, id)?.iter().map(|one| one.meeting).collect() } else { vec![id] };
    let told = session.meeting_answers(AnswerAct::Give { meetings, answer }).map_err(|error| failed(error, answers_refusal))?;
    let Answered::Tallies(all) = told else { return Err("The server did not say how that went.".into()) };
    let said = all.first().map(|one| (words(one.mine), counts(one))).unwrap_or_default();
    Ok(if all.len() == 1 { format!("{}. {}", said.0, said.1).trim_end().to_owned() } else { format!("{}: {}.", said.0, counted(all.len())) })
}

fn counted(meetings: usize) -> String {
    if meetings == 1 { "1 meeting".to_owned() } else { format!("{meetings} meetings") }
}

/// `meeting attendance <number>.<version> [file [<folder>]]`: who came to a meeting and when, on the screen or as a file for a
/// spreadsheet, in Downloads or another folder.
fn attendance(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    let (name, rest) = word(rest);
    let (id, _) = named(name)?;
    let (what, folder) = word(rest);
    if !["", "file"].contains(&what) {
        return Err("After the meeting's number comes nothing, or file and a folder.".into());
    }
    if !session.attendance_offered() {
        return Err(NO_ATTENDANCE.into());
    }
    let attendance = session.attendance(id).map_err(|error| failed(error, meeting_refusal))?;
    let clock = Some(clock());
    if what.is_empty() || attendance.people.is_empty() {
        let mut lines = vec![attendance_words(clock, &attendance)];
        let said = |person| format!("{}: {}", printable(&attended_name(person)), attended_words(clock, attendance.started_ms, person));
        lines.extend(attendance.people.iter().map(said));
        return Ok(lines.join("\n"));
    }
    let (folder, name) = (folder.trim(), attendance_file_name(&format!("meeting {id}")));
    let to = if folder.is_empty() { downloads_path(&name) } else { path_in(Path::new(folder), &name) };
    let saved = meeting_file::write_attendance(&attendance, to).map_err(|error| format!("The file could not be written ({error})."))?;
    Ok(format!("Saved {}.", printable(&saved.display().to_string())))
}

/// `meeting notes <number>.<version> [add <text>|from <file>]`: the notes of a meeting, with a line added to their end, or with
/// the text of a file in their place. What somebody else saves at that moment stays in them.
fn notes(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    let (name, rest) = word(rest);
    let (id, _) = named(name)?;
    let (what, rest) = word(rest);
    if !session.notes_offered() {
        return Err(NO_NOTES.into());
    }
    let read = |session: &mut SignedInSession, known| session.notes(id, known).map_err(|error| failed(error, notes_refusal));
    let mut now = read(session, 0)?.unwrap_or_default();
    let mut text = match (what, rest.trim()) {
        ("", _) if now.text.is_empty() => return Ok("This meeting has no notes.".into()),
        ("", _) => {
            let lines = now.text.split('\n').map(printable).collect::<Vec<_>>().join("\n");
            return Ok(format!("Saved by {}, {}:\n{lines}", printable(&now.by), dated_time(Some(clock()), now.at_ms)));
        }
        ("add", "") | ("from", "") => return Err("Say what to add, or which file to read.".into()),
        ("add", line) if now.text.is_empty() => line.to_owned(),
        ("add", line) => format!("{}\n{line}", now.text),
        ("from", file) => std::fs::read_to_string(file).map_err(|error| format!("The file could not be read ({error})."))?.replace("\r\n", "\n"),
        _ => return Err("After the meeting's number comes nothing, add and a text, or from and a file.".into()),
    };
    if text.len() > MAX_BODY {
        return Err(format!("Notes can be up to {MAX_BODY} bytes."));
    }
    for _ in 0..SAVES {
        match session.save_notes(id, now.version, &text) {
            Ok(_) => return Ok("Saved the notes.".into()),
            Err(LabError::Chat(ChatError::Rejected(E_CONFLICT))) => {
                let Some(newer) = read(session, now.version)? else { continue };
                text = merge(&now.text, &text, &newer.text).0;
                now = newer;
            }
            Err(error) => return Err(failed(error, notes_refusal)),
        }
    }
    Err("Others keep changing the notes. Try again.".into())
}

/// `meeting roles <number>.<version> [<change>]`: who may speak, show a camera and share a screen when the meeting begins, after a
/// change in the words that `crewcraft lab call` has for it too.
fn roles(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    let (name, rest) = word(rest);
    let (id, _) = named(name)?;
    let act = match rest.trim() {
        "" => CallAct::Look,
        change => match call_command::act(change) {
            Some(Ok(act)) if act.is_about_roles() => act,
            Some(Err(why)) => return Err(why),
            _ => return Err("After the meeting's number comes nothing, only presenters, everybody, present or present no more.".into()),
        },
    };
    if !session.meeting_roles_offered() {
        return Err(NO_ROLES.into());
    }
    let now = session.meeting_roles(id, act).map_err(|error| failed(error, roles_refusal))?.roles;
    if now.only == 0 {
        return Ok(format!("Everybody may {}.", in_words(EVERYTHING)));
    }
    let mut lines = vec![format!("Only presenters may {}.", in_words(now.only))];
    lines.extend(now.presenters.iter().map(|person| format!("{} presents.", printable(person))));
    Ok(lines.join("\n"))
}

/// `meeting guests <start> <minutes> <days> <name> | <title> [| <agenda>]`: the link, or its code, is said once, here.
fn with_guests(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    let (start_ms, duration, rest) = when(rest)?;
    let (days, rest) = word(rest);
    let days: u64 = days.parse().map_err(|_| "After the minutes comes how many days the guests' link works, up to 30.")?;
    let (host, rest) = rest.split_once('|').ok_or("Write the name guests see, then | and the title.")?;
    let (title, agenda) = about(rest);
    let expires_ms = days.checked_mul(DAY_MS).and_then(|days| (clock().now_ms)().checked_add(days)).ok_or(guest_refusal(4))?;
    if expires_ms < start_ms.saturating_add(u64::from(duration) * 60_000) {
        return Err("The guests' link would end before the meeting does. Let it work for more days, up to 30.".into());
    }
    let (room, host_name) = (room.to_owned(), host.trim().to_owned());
    let draft = GuestMeetingDraft { room, start_ms, duration, title, agenda, host_name, expires_ms, lobby: true, confirm_direct: false };
    match session.guest_save(GuestMeetingChange::Create(draft)).map_err(|error| failed(error, guest_refusal))? {
        GuestReply::Created { lobby, code } => {
            let link = match session.guest_link(lobby.meeting, &code) {
                Some(Ok(link)) => format!("link for guests, which is not shown again: {link}"),
                Some(Err(_)) | None => format!("code for guests, which is not shown again: {}", printable(&code.0)),
            };
            Ok(format!("The meeting is scheduled, as number {}. The {link}\n{}", lobby.meeting, guests(&lobby)))
        }
        GuestReply::Lobby(_) | GuestReply::Place(_) => Err(guest_refusal(0).into()),
    }
}

/// `lobby <meeting>` and what to do in it.
fn lobby(session: &mut SignedInSession, _room: &str, rest: &str) -> Result<String, String> {
    const USE: &str = "Use lobby <meeting>, with admit, decline or remove and a guest's number, or with on, off or close.";
    if !session.guest_meetings_offered() {
        return Err(NO_GUESTS.into());
    }
    let (id, rest) = word(rest);
    // The version, if it is there as `meetings` shows it, says nothing about the lobby.
    let meeting = id.split('.').next().and_then(|id| id.parse::<u64>().ok()).filter(|id| *id != 0).ok_or(USE)?;
    let words: Vec<_> = rest.split_whitespace().collect();
    let now = session.guest_list(meeting).map_err(|error| failed(error, guest_refusal))?;
    let revision = now.revision;
    let set = |lobby| GuestMeetingChange::SetLobby { meeting, revision, lobby, confirm_direct: !lobby };
    let then = match words[..] {
        [] => Ok(now),
        ["on"] | ["off", "anyone"] => session.guest_save(set(words[0] == "on")).and_then(|reply| match reply {
            GuestReply::Lobby(lobby) => Ok(lobby),
            GuestReply::Created { .. } | GuestReply::Place(_) => Err(LabError::Chat(ChatError::UnexpectedResponse)),
        }),
        ["off"] => {
            let warning = "New guests will enter directly. Anyone already waiting still needs a decision.";
            return Err(format!("{warning} If that is right, write lobby {meeting} off anyone."));
        }
        ["close"] => session.guest_close(meeting, revision),
        [what @ ("admit" | "decline" | "remove"), guest] => {
            let guest = guest.parse::<u64>().map_err(|_| USE)?;
            let decision = match what {
                "admit" => GuestDecision::Admit,
                "decline" => GuestDecision::Decline,
                _ => GuestDecision::Remove,
            };
            session.guest_decide(meeting, guest, revision, decision)
        }
        _ => return Err(USE.into()),
    };
    then.map(|lobby| guests(&lobby)).map_err(|error| failed(error, guest_refusal))
}

/// How the lobby stands, and who is in it.
fn guests(lobby: &GuestLobby) -> String {
    let until = dated_time(Some(clock()), lobby.expires_ms);
    let mut lines = vec![match (lobby.closed, lobby.lobby) {
        (true, _) => "The guests' link is closed.".to_owned(),
        (false, true) => format!("Guests wait in the lobby until somebody admits them. Their link works until {until}."),
        (false, false) => format!("Guests enter directly. Their link works until {until}."),
    }];
    if !lobby.closed {
        lines.push("They can come in from 15 minutes before the start until 60 minutes after the end, and while the call runs.".to_owned());
    }
    lines.extend(lobby.entries.iter().map(|entry| {
        let state = match entry.state {
            GuestState::Waiting => "waiting",
            GuestState::Admitted => "admitted",
            GuestState::Declined => "declined",
            GuestState::Removed => "removed",
        };
        format!("{} {} ({state})", entry.guest, printable(&entry.name))
    }));
    if lobby.entries.is_empty() {
        lines.push("No guests have asked to join.".to_owned());
    }
    lines.join("\n")
}
