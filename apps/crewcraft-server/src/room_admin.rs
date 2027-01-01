//! The operator's operations on rooms, and the lists of who and what there is (task T507): make a room, put a person in
//! it or take them out, and list the server's people, its rooms and the people in one room.
//!
//! Owns: these operations on open stores, their lines in the audit log, the sentence an operator reads when taking
//! somebody out is refused, the lines of the lists, and how a long list is asked for in pages.
//! Called by: the commands in `main` when no server runs, and by `control` for a running server, so both answer alike.
//! Does not own: the rules (`members`, `room`), or a service's place in a room (`service_admin`).
//!
//! Each change leaves one line in the audit log, a refusal or a change that was made before none:
//! - `room.create <room> by <owner>`
//! - `room.add <room> <member> by <owner>`
//! - `room.remove <room> <member> by <owner>`

use crewcraft_proto::directory::{Entry, Field};
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_server_core::account_store::{AccountStore, AppendLog};
use crewcraft_server_core::call_reports::Counts as Quality;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::import::ARCHIVE_OWNER;
use crewcraft_server_core::members::{Asked, MemberError};
use crewcraft_server_core::new_room::Accounts;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::service;
use crewcraft_server_core::teams;
use crewcraft_server_core::usage::{Counts, MAX_DAYS};

use crate::service_admin::Record;

/// Make a room owned by `owner`, and return its short name.
pub fn create(rooms: &mut DurableServer, record: Record<'_>, owner: &str, name: &str) -> Result<String, String> {
    let room = rooms.create_room(owner, name).map_err(|error| format!("{error:?}"))?;
    record.operator(&format!("the room {room} is made"), &["room.create", &room, "by", owner])?;
    Ok(room)
}

/// Put `member` in `room`, in the name of its owner `owner`.
pub fn add(rooms: &mut DurableServer, record: Record<'_>, room: &str, owner: &str, member: &str) -> Result<(), String> {
    of_the_team(rooms, room, member)?;
    if let Some(general) = teams::outside(rooms.server(), room, member) {
        return Err(format!("{room} is a private channel, for people of its team: add {member} to {general} first"));
    }
    rooms.add_member(room, owner, member, Role::Member).map_err(|error| format!("{error:?}"))?;
    record.operator(&format!("{member} is in {room}"), &["room.add", room, member, "by", owner])
}

/// Refuse a person in a channel that has the people of its team, and say where they are changed (task T533).
fn of_the_team(rooms: &DurableServer, room: &str, member: &str) -> Result<(), String> {
    match teams::general_of(rooms.server(), room).filter(|_| service::name_of(member).is_none()) {
        Some(general) => Err(format!("{room} is a channel, with the people of its team: add them to {general} or take them out of it")),
        None => Ok(()),
    }
}

/// Take `member` out of `room`, in the name of `owner`, as the app does: the room gets the line, their call and the guest
/// links of the meetings they made there end. `Ok(false)` when they were not in it.
pub fn remove<L: AppendLog>(
    accounts: &AccountStore<L>,
    rooms: &mut DurableServer,
    record: Record<'_>,
    room: &str,
    owner: &str,
    member: &str,
) -> Result<bool, String> {
    if service::name_of(member).is_some() {
        return Err(format!("{member} is a service; use service-leave"));
    }
    of_the_team(rooms, room, member)?;
    let was_in = rooms.server().room(room).is_ok_and(|room| room.role(member).is_some());
    let asked = Asked { room, person: member, change: MemberChange::Remove, seen: MemberRole::Member };
    rooms.change_member(owner, &asked, &Accounts { store: accounts, authorizer: true }, record.now_ms).map_err(|error| match error {
        MemberError::NoSuchRoom => format!("there is no room {room}, or {owner} is not in it"),
        MemberError::Fixed => format!("who is in {room} never changes: it is a direct message, somebody's notes or an archive"),
        MemberError::NotAllowed => format!("{owner} may not take {member} out of {room}"),
        MemberError::LastOwner => format!("{member} is the only owner of {room} who can sign in"),
        other => format!("the room store refused: {other:?}"),
    })?;
    if was_in {
        record.operator(&format!("{member} is out of {room}"), &["room.remove", room, member, "by", owner])?;
    }
    Ok(was_in)
}

/// A list an operator can ask for. The lines of each start with what is unique in it, and are in that order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List<'a> {
    /// `address TAB active, added or no device TAB devices that work TAB moderator or -`. Added: named before their first
    /// sign-in. Active says nothing of what an external authorizer decides.
    People,
    /// `room TAB room, archived, archive or direct TAB people TAB its first owner TAB name`, of one person or of the server.
    /// Direct messages and archived one-to-one conversations are in it only when `direct` is set, and notes never.
    Rooms { of: Option<&'a str>, direct: bool },
    /// `address TAB owner, admin, member or guest`.
    Members { room: &'a str },
    /// `group TAB how many people`, of the groups a message can mention (task T520).
    Groups,
    /// `address TAB name TAB title TAB department TAB manager TAB phone TAB location` of everybody (task T560).
    Directory,
    /// The addresses in one group.
    Group { name: &'a str },
    /// `USAGE_HEAD`, a line with those numbers for each of the last `days` days up to `now_ms`, and one that starts with
    /// `all` for them together (task T522).
    Usage { days: &'a str, now_ms: u64 },
    /// `QUALITY_HEAD`, and the same lines of what the apps said of the sound of their calls (task T580).
    CallQuality { days: &'a str, now_ms: u64 },
    /// How long messages are kept, what is held, and how many are older at `now_ms` (`keeping_admin`, task T577).
    Kept { now_ms: u64 },
    /// What people may do, all of them or one (`rules_admin`, task T656).
    Rules { person: Option<&'a str> },
}

/// What the numbers of `List::Usage` are. It starts with what sorts before every day.
pub const USAGE_HEAD: &str = "#day\tpeople\tmessages\tby services\tfiles\tcalls\tunanswered\tcall minutes";

/// What the numbers of `List::CallQuality` are.
pub const QUALITY_HEAD: &str = "#day\tin calls\tno media server\tno way through\tcut off\tpoor\tno microphone\tno speaker\tseconds to connect";

/// The lines of `list`, in order.
pub fn lines<L: AppendLog>(accounts: &AccountStore<L>, rooms: &DurableServer, list: List<'_>) -> Result<Vec<String>, String> {
    let mut lines = match list {
        List::People => people(accounts),
        List::Rooms { of, direct } => {
            if let Some(email) = of.filter(|email| !accounts.knows(email) && rooms.server().rooms_of(email).is_empty()) {
                return Err(format!("no one has an account as {email}, and no room has them"));
            }
            rooms_of(rooms, of, direct)
        }
        List::Members { room } => {
            let found = rooms.server().room(room).map_err(|_| format!("there is no room {room}"))?;
            let people = found.members().into_iter().filter(|(member, _)| member != ARCHIVE_OWNER);
            people.map(|(member, role)| format!("{member}\t{}", role_word(role))).collect()
        }
        List::Directory => {
            let line = |entry: &Entry| Field::ALL.iter().fold(entry.address.clone(), |line, field| format!("{line}\t{}", entry.details.get(*field)));
            rooms.directory(&Accounts { store: accounts, authorizer: true }).iter().map(line).collect()
        }
        List::Rules { person } => {
            if let Some(person) = person.filter(|person| !accounts.knows(person) && !accounts.expects(person)) {
                return Err(format!("nobody here has the address {person}"));
            }
            crate::rules_admin::lines(rooms, person)
        }
        List::Kept { now_ms } => crate::keeping_admin::lines(rooms, now_ms),
        List::Groups => rooms.server().groups().iter().map(|(name, people)| format!("{name}\t{}", people.len())).collect(),
        List::Group { name } => {
            let people = rooms.server().groups().get(&name.to_lowercase()).ok_or_else(|| format!("there is no group {name}"))?;
            people.iter().cloned().collect()
        }
        List::Usage { days, now_ms } => {
            let (each, all) = rooms.usage(now_ms, days_of(days)?);
            each.iter().map(|(day, counts)| usage_line(&day.to_string(), counts)).chain([USAGE_HEAD.to_owned(), usage_line("all", &all)]).collect()
        }
        List::CallQuality { days, now_ms } => {
            let (each, all) = rooms.call_quality(now_ms, days_of(days)?);
            each.iter()
                .map(|(day, counts)| quality_line(&day.to_string(), counts))
                .chain([QUALITY_HEAD.to_owned(), quality_line("all", &all)])
                .collect()
        }
    };
    lines.sort_unstable();
    Ok(lines)
}

fn days_of(days: &str) -> Result<u16, String> {
    let days = days.parse().ok().filter(|days| (1..=MAX_DAYS).contains(days));
    days.ok_or_else(|| format!("say for how many days, from 1 to {MAX_DAYS}"))
}

fn quality_line(day: &str, counts: &Quality) -> String {
    let Quality { reports, no_server, no_way, cut, poor, no_microphone, no_speaker, .. } = counts;
    let wait = counts.wait_ms().map_or_else(|| "-".to_owned(), |ms| format!("{}.{}", ms / 1000, ms % 1000 / 100));
    format!("{day}\t{reports}\t{no_server}\t{no_way}\t{cut}\t{poor}\t{no_microphone}\t{no_speaker}\t{wait}")
}

fn usage_line(day: &str, counts: &Counts) -> String {
    let Counts { people, messages, by_services, files, calls, unanswered, call_ms } = counts;
    // A call of a few seconds is not no call.
    let minutes = call_ms.div_ceil(60_000);
    format!("{day}\t{people}\t{messages}\t{by_services}\t{files}\t{calls}\t{unanswered}\t{minutes}")
}

pub(crate) fn role_word(role: Role) -> &'static str {
    match role {
        Role::Guest => "guest",
        Role::Member => "member",
        Role::Admin => "admin",
        Role::Owner => "owner",
    }
}

fn people<L: AppendLog>(accounts: &AccountStore<L>) -> Vec<String> {
    let line = |email: &str| {
        let devices = accounts.devices_of(email).iter().filter(|device| !device.revoked).count();
        let state = if accounts.expects(email) { "added" } else { ["active", "no device"][usize::from(devices == 0)] };
        let roles = match (accounts.administers(email, false), accounts.moderates(email, false)) {
            (true, true) => "administrator, moderator",
            (true, false) => "administrator",
            (false, true) => "moderator",
            (false, false) => "-",
        };
        format!("{email}\t{state}\t{devices}\t{roles}")
    };
    accounts.emails().chain(accounts.expected()).map(line).collect()
}

fn rooms_of(rooms: &DurableServer, of: Option<&str>, direct: bool) -> Vec<String> {
    let mut lines = Vec::new();
    for about in rooms.about_rooms() {
        if (about.one_to_one && !direct) || of.is_some_and(|email| !about.members.iter().any(|(member, _)| member == email)) {
            continue;
        }
        let kind = match (about.archive, about.put_away, about.one_to_one) {
            (true, ..) => "archive",
            (_, true, _) => "archived",
            (_, _, one_to_one) => ["room", "direct"][usize::from(one_to_one)],
        };
        let people = about.members.iter().filter(|(member, _)| member != ARCHIVE_OWNER);
        let owner = people.clone().find(|(_, role)| *role == Role::Owner).map_or("-", |(member, _)| member);
        lines.push(format!("{}\t{kind}\t{}\t{owner}\t{}", about.slug, people.clone().count(), about.name));
    }
    lines
}

/// The lines after the one that starts with `after`, as many as fit in `budget` bytes but at least one, and whether there
/// are more. Asked again with the start of the last line, it goes on there, whatever came or went in between.
pub fn page<'a>(lines: &'a [String], after: &str, budget: usize) -> (Vec<&'a str>, bool) {
    let mut rest = lines.iter().map(String::as_str).filter(|line| start(line) > after).peekable();
    let (mut shown, mut bytes) = (Vec::new(), 0);
    while let Some(line) = rest.next_if(|line| shown.is_empty() || bytes + line.len() < budget) {
        bytes += line.len() + 1;
        shown.push(line);
    }
    (shown, rest.peek().is_some())
}

/// What a line starts with: the address or the room's short name.
pub fn start(line: &str) -> &str {
    line.split('\t').next().unwrap_or_default()
}
