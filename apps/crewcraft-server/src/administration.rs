//! What an administrator of the server does from the app about its people (task T572) and rooms (task T574), and how long messages are kept (task T639).
//!
//! Owns: `administer`, who may do it to whom, and the frames that answer it. Called by: `stored_device_auth`, with the account
//! store held after the session was checked, and `device_session`. Does not own: the rules of accounts (`account_store`), or
//! issuing an invitation (`lab_admin::invite`).
//!
//! Whether somebody is an administrator is looked up for each request. They cannot change themselves this way, nor another
//! administrator or a moderator: whoever gets hold of one administrator's device can then not lock the others out, or become
//! somebody who reads everything. Those people are looked after with the commands on the server.
//!
//! Each change is written to the audit log before it is made, in the words of `person_admin` and with the administrator's name.
//! What cannot be written there is not done.
//!
//! Somebody who leaves (task T573) is taken out of their rooms too, as with `person_admin::left`, which also works out what
//! that means. The rooms are locked for that and for what is asked about rooms, after the accounts, as everywhere.
//!
//! Of a room they see what it is called and who is in it, and nothing that is written there. They can give somebody in it
//! another role or take them out, and put nobody in (`looked_after`). Looking is written to the audit log too.
//!
//! How long messages are kept is the same as with the command `retention`, in the same words in the audit log, for the server and
//! for the rooms they look after. They are not told of a hold.
//!
//! What people may do (task T656) is the same as with the command `rule`, in the same words in the audit log, and the groups of
//! people (task T657) the same as with `group-add` and `group-remove`. An administrator can put anybody in a group, themselves
//! too: a group lets nobody read anything, and whom a rule is for is theirs to say anyway.
//!
//! How the apps look (task T654) is what `server_look` keeps in files, and this changes the same files.

use crewcraft_accounts::identity::normalize_email;
use crewcraft_proto::administration::{AdminAct, AdminAnswer, Farewell, Invitation, Listed, MAX_LISTED, MAX_NAMED, Standing, encode_administration};
use crewcraft_proto::devices::{OwnDevice, encode_devices};
use crewcraft_proto::frame;
use crewcraft_proto::keeping::Keep;
use crewcraft_proto::members::MemberChange;
use crewcraft_proto::message::CodecError;
use crewcraft_proto::people_groups::GroupAct;
use crewcraft_proto::request::{Response, encode_response};
use crewcraft_proto::rules::RuleAct;
use crewcraft_proto::server_look::{Colors, LookAct, LookSettings};
use crewcraft_server_core::account_store::{AccountStore, AppendLog};
use crewcraft_server_core::dispatch::{
    E_BAD_FILE, E_BAD_NAME, E_BAD_TEXT, E_CONFLICT, E_LAST_OWNER, E_NAME_TAKEN, E_NO_SUCH_DEVICE, E_NO_SUCH_FILE, E_NO_SUCH_PERSON, E_NO_SUCH_ROOM,
    E_NOT_ALLOWED, E_OTHER, E_ROOM_FULL,
};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::keeping::Period;
use crewcraft_server_core::members::{Asked, MemberError};
use crewcraft_server_core::new_room::Accounts;
use crewcraft_server_core::people_groups::GroupError;
use crewcraft_server_core::rules::RuleError;
use crewcraft_server_core::service;

use std::sync::Mutex;

use crate::audit_file::Audit;
use crate::group_admin::named_like;
use crate::keeping_admin::AS_SERVER;
use crate::lab_admin::{self, DisplayFailed, IssuedCode, ProtectedDisplay};
use crate::server_look::{LookFiles, Unchanged, logo_words};

/// What came of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Administered {
    Answer(AdminAnswer),
    Devices(Vec<OwnDevice>),
    /// How much changed; 0 when it was so already.
    Done(u64),
    /// Nothing was done, for the reason of this code.
    Refused(u16),
}

/// Whoever asks, and what the server knows besides the accounts.
pub struct Asking<'a> {
    pub user: &'a str,
    /// Whether an external authorizer decides who may use the server.
    pub authorizer: bool,
    /// Whether people sign in through their organization.
    pub organization: bool,
    pub audit: Option<&'a Audit>,
    pub rooms: &'a Mutex<DurableServer>,
    /// The files that say how the apps look (task T654).
    pub look: Option<&'a LookFiles>,
    pub now_ms: u64,
}

struct Captured(Option<String>);

impl ProtectedDisplay for Captured {
    fn show(&mut self, issued: &IssuedCode<'_>) -> Result<(), DisplayFailed> {
        self.0 = Some(issued.code().to_owned());
        Ok(())
    }
}

/// An invitation for a device of `person`, who is in the accounts or is to be; an error code when there is none.
pub(crate) fn invitation<L: AppendLog>(
    accounts: &mut AccountStore<L>,
    person: &str,
    lasts_ms: Option<u64>,
    organization: bool,
    now_ms: u64,
) -> Result<Invitation, u16> {
    let mut shown = Captured(None);
    let receipt = lab_admin::invite(accounts, person, lasts_ms, now_ms, &mut shown).map_err(|_| E_OTHER)?;
    Ok(Invitation { code: shown.0.ok_or(E_OTHER)?, expires_ms: receipt.expires_ms, organization })
}

/// Do `act` for `asking.user`, if they are an administrator.
pub fn administer<L: AppendLog>(accounts: &mut AccountStore<L>, asking: &Asking<'_>, act: &AdminAct) -> Administered {
    if !accounts.administers(asking.user, asking.authorizer) {
        return Administered::Refused(E_NOT_ALLOWED);
    }
    carry_out(accounts, asking, act).unwrap_or_else(Administered::Refused)
}

fn carry_out<L: AppendLog>(accounts: &mut AccountStore<L>, asking: &Asking<'_>, act: &AdminAct) -> Result<Administered, u16> {
    let record = |parts: &[&str]| {
        let written = asking.audit.is_some_and(|audit| audit.record(asking.user, parts, asking.now_ms).is_ok());
        if written { Ok(()) } else { Err(E_OTHER) }
    };
    let address = |person: &str| -> Result<String, u16> {
        match normalize_email(person) {
            Ok(address) if service::name_of(&address).is_none() => Ok(address),
            _ => Err(E_BAD_TEXT),
        }
    };
    let touch = |accounts: &AccountStore<L>, person: &str| -> Result<String, u16> {
        let person = address(person)?;
        let has_role = person == asking.user || accounts.administers(&person, asking.authorizer) || accounts.moderates(&person, asking.authorizer);
        if has_role { Err(E_NOT_ALLOWED) } else { Ok(person) }
    };
    match act {
        AdminAct::People { contains, after } => Ok(Administered::Answer(people(accounts, asking, contains, after))),
        AdminAct::Devices { person } => Ok(Administered::Devices(accounts.own_devices(&address(person)?, asking.now_ms))),
        AdminAct::Add { person } => {
            let person = address(person)?;
            if accounts.expects(&person) {
                return Ok(Administered::Done(0));
            }
            if accounts.knows(&person) {
                return Err(E_CONFLICT);
            }
            record(&["person.add", &person])?;
            accounts.expect_person(&person).map(|added| Administered::Done(u64::from(added))).map_err(|_| E_OTHER)
        }
        AdminAct::Invite { person } => {
            let person = touch(accounts, person)?;
            record(&["person.invite", &person])?;
            let invitation = invitation(accounts, &person, None, asking.organization, asking.now_ms)?;
            Ok(Administered::Answer(AdminAnswer::Invitation(invitation)))
        }
        AdminAct::RemoveDevice { person, device } => {
            let person = touch(accounts, person)?;
            if !accounts.devices_of(&person).iter().any(|one| one.id == *device && !one.revoked) {
                return Err(E_NO_SUCH_DEVICE);
            }
            record(&["device.revoke", &person, &device.to_string()])?;
            accounts.revoke_device(&person, *device).map(|done| Administered::Done(u64::from(done))).map_err(|_| E_OTHER)
        }
        AdminAct::StartOver { person } => {
            let person = touch(accounts, person)?;
            if !accounts.knows(&person) && !accounts.invited(&person) {
                return Err(E_NO_SUCH_PERSON);
            }
            record(&["person.reset", &person])?;
            accounts.reset_person(&person).map(|devices| Administered::Done(devices as u64)).map_err(|_| E_OTHER)
        }
        AdminAct::Leaves { person, successor, now } => {
            let person = touch(accounts, person)?;
            let successor = if successor.is_empty() { None } else { Some(address(successor)?) };
            // Whom `person_admin::left` would refuse.
            if successor.as_ref().is_some_and(|successor| *successor == person || !accounts.can_take_part(successor, true)) {
                return Err(E_CONFLICT);
            }
            let mut rooms = asking.rooms.lock().map_err(|_| E_OTHER)?;
            let has_way_in = accounts.knows(&person) || accounts.invited(&person);
            if !has_way_in && rooms.server().rooms_of(&person).is_empty() {
                return Err(E_NO_SUCH_PERSON);
            }
            let farewell = leaves(accounts, &mut rooms, &person, successor.as_deref(), true, asking.now_ms)?;
            if *now {
                if has_way_in {
                    record(&["person.reset", &person])?;
                }
                if farewell.rooms > 0 {
                    record(&["person.left", &person, &farewell.rooms.to_string()])?;
                }
                if has_way_in {
                    accounts.reset_person(&person).map_err(|_| E_OTHER)?;
                }
                leaves(accounts, &mut rooms, &person, successor.as_deref(), false, asking.now_ms)?;
            }
            Ok(Administered::Answer(AdminAnswer::Farewell(farewell)))
        }
        AdminAct::Rooms { contains, after } => {
            if contains.chars().any(char::is_control) {
                return Err(E_BAD_TEXT);
            }
            let words = contains.trim();
            // Once for each list, and not for each page of it.
            if after.is_empty() {
                if words.is_empty() { record(&["room.list"])? } else { record(&["room.list", words])? }
            }
            let rooms = asking.rooms.lock().map_err(|_| E_OTHER)?;
            let (rooms, more) = rooms.shared_rooms(words, after, &Accounts { store: accounts, authorizer: true }, MAX_LISTED);
            Ok(Administered::Answer(AdminAnswer::Rooms { rooms, more }))
        }
        AdminAct::RoomPeople { room } => {
            let (people, more) = asking.rooms.lock().map_err(|_| E_OTHER)?.people_of(room).map_err(refused)?;
            record(&["room.people", room])?;
            Ok(Administered::Answer(AdminAnswer::RoomPeople { people, more }))
        }
        AdminAct::RoomMember { room, person, change, seen } => {
            let asked = Asked { room, person, change: *change, seen: *seen };
            // As somebody leaves: with `authorizer`, somebody it refused owns nothing.
            let known = Accounts { store: accounts, authorizer: true };
            let mut rooms = asking.rooms.lock().map_err(|_| E_OTHER)?;
            if !rooms.look_after(asking.user, &asked, &known, true, asking.now_ms).map_err(refused)? {
                return Ok(Administered::Done(0));
            }
            match change {
                MemberChange::MakeMember => record(&["room.role", room, "member", person])?,
                MemberChange::MakeAdmin => record(&["room.role", room, "admin", person])?,
                MemberChange::MakeOwner => record(&["room.role", room, "owner", person])?,
                _ => record(&["room.remove", room, person])?,
            }
            rooms.look_after(asking.user, &asked, &known, false, asking.now_ms).map_err(refused)?;
            Ok(Administered::Done(1))
        }
        AdminAct::Kept { room } => {
            let kept = asking.rooms.lock().map_err(|_| E_OTHER)?.kept(room, None, asking.now_ms).map_err(refused)?;
            Ok(Administered::Answer(AdminAnswer::Kept(kept)))
        }
        AdminAct::KeepFor { room, keep, now } => {
            let which = Some(room.as_str()).filter(|room| !room.is_empty());
            let (period, words) = match keep {
                Keep::AsServer if which.is_none() => return Err(E_BAD_TEXT),
                Keep::AsServer => (None, AS_SERVER.to_owned()),
                Keep::Forever => (Some(Period::Forever), "forever".to_owned()),
                Keep::Days(days) => (Some(Period::Days(*days)), days.to_string()),
            };
            let mut rooms = asking.rooms.lock().map_err(|_| E_OTHER)?;
            let before = rooms.kept(room, None, asking.now_ms).map_err(refused)?;
            let kept = rooms.kept(room, Some(*keep), asking.now_ms).map_err(refused)?;
            if *now && (before.server, before.room) != (kept.server, kept.room) {
                record(&["retention.set", which.unwrap_or(AS_SERVER), &words])?;
                rooms.keep_for(which, period, asking.now_ms).map_err(|_| E_OTHER)?;
            }
            Ok(Administered::Answer(AdminAnswer::Kept(kept)))
        }
        AdminAct::Rules(act) => {
            let mut rooms = asking.rooms.lock().map_err(|_| E_OTHER)?;
            let person = match act {
                RuleAct::Read { person: None } => None,
                RuleAct::Read { person: Some(person) } => {
                    let person = address(person)?;
                    if !accounts.knows(&person) && !accounts.expects(&person) && !accounts.invited(&person) {
                        return Err(E_NO_SUCH_PERSON);
                    }
                    Some(person)
                }
                RuleAct::Set { doing, who } => {
                    let why = |error| match error {
                        RuleError::NoSuchGroup(_) => E_NO_SUCH_PERSON,
                        RuleError::Bad => E_BAD_TEXT,
                        RuleError::Durable(_) => E_OTHER,
                    };
                    if rooms.would_set_rule(*doing, who).map_err(why)? {
                        record(&["rule.set", doing.word(), &who.words()])?;
                        rooms.set_rule(*doing, who.clone()).map_err(why)?;
                    }
                    None
                }
            };
            Ok(Administered::Answer(AdminAnswer::Rules(rooms.rules_now(person.as_deref()))))
        }
        AdminAct::Groups(act) => {
            let mut rooms = asking.rooms.lock().map_err(|_| E_OTHER)?;
            let known = Accounts { store: accounts, authorizer: true };
            let group = match act {
                GroupAct::Read { group } => group.as_deref().map(str::to_lowercase),
                GroupAct::PutIn { group, person } => {
                    let (group, person) = (group.to_lowercase(), address(person)?);
                    let why = |error| match error {
                        GroupError::BadName => E_BAD_NAME,
                        GroupError::NoSuchPerson => E_NO_SUCH_PERSON,
                        GroupError::Full => E_ROOM_FULL,
                        GroupError::Durable(_) => E_OTHER,
                    };
                    if named_like(accounts, &rooms, &group).is_some() {
                        return Err(E_NAME_TAKEN);
                    }
                    if rooms.would_put_in_group(&group, &person, &known).map_err(why)? {
                        record(&["group.add", &group, &person])?;
                        rooms.put_in_group(&group, &person, &known).map_err(why)?;
                    }
                    Some(group)
                }
                GroupAct::TakeOut { group, person } => {
                    let (group, person) = (group.to_lowercase(), address(person)?);
                    if rooms.groups_of(&person).contains(&group) {
                        record(&["group.remove", &group, &person])?;
                        rooms.take_out_of_group(&group, &person).map_err(|_| E_OTHER)?;
                    }
                    Some(group)
                }
            };
            Ok(Administered::Answer(AdminAnswer::Groups(rooms.groups_now(group.as_deref()))))
        }
        AdminAct::Look(act) => {
            let files = asking.look.ok_or(E_OTHER)?;
            let groups = asking.rooms.lock().map_err(|_| E_OTHER)?.group_names();
            let words = look_words(act);
            let recorded = || record(&words.iter().map(String::as_str).collect::<Vec<_>>()).is_ok();
            files.change(act, groups, recorded).map(|now| Administered::Answer(AdminAnswer::Look(now))).map_err(|why| match why {
                Unchanged::BadText => E_BAD_TEXT,
                Unchanged::BadFile => E_BAD_FILE,
                Unchanged::NoSuchTheme => E_NO_SUCH_FILE,
                Unchanged::NoSuchGroup => E_NO_SUCH_PERSON,
                Unchanged::Full => E_ROOM_FULL,
                Unchanged::NotRecorded => E_OTHER,
                Unchanged::BadFilesNow(error) => {
                    eprintln!("crewcraft-server: the look cannot be changed from the app: {error}");
                    E_CONFLICT
                }
                Unchanged::NotWritten(error) => {
                    eprintln!("crewcraft-server: the look could not be written: {error}");
                    E_OTHER
                }
            })
        }
    }
}

/// What the audit log says of a change to the look.
fn look_words(act: &LookAct) -> Vec<String> {
    let for_whom = |groups: &[String]| if groups.is_empty() { "everybody".to_owned() } else { groups.join(",") };
    let id = |file: &[u8]| crewcraft_theme::load_addon(file).map_or("none".to_owned(), |addon| addon.theme.id);
    match act {
        LookAct::Read => Vec::new(),
        LookAct::Set(LookSettings { colors, organization, theme }) => {
            let colors = match colors {
                Colors::AsDevice => "system",
                Colors::Light => "light",
                Colors::Dark => "dark",
            };
            let or_none = |text: &Option<String>| text.clone().unwrap_or("none".into());
            vec!["look.set".into(), or_none(organization), or_none(theme), colors.into()]
        }
        LookAct::Add { file, groups } => vec!["theme.add".into(), id(file), for_whom(groups)],
        LookAct::For { theme, groups } => vec!["theme.for".into(), theme.clone(), for_whom(groups)],
        LookAct::Remove { theme } => vec!["theme.remove".into(), theme.clone()],
        LookAct::Logo(logo) => vec!["look.logo".into(), logo_words(logo.as_deref())],
    }
}

/// The code that says why nothing was changed in a room.
fn refused(error: MemberError) -> u16 {
    match error {
        MemberError::NoSuchRoom | MemberError::Fixed => E_NO_SUCH_ROOM,
        MemberError::NotAllowed => E_NOT_ALLOWED,
        MemberError::NoSuchPerson => E_NO_SUCH_PERSON,
        MemberError::Changed => E_CONFLICT,
        MemberError::LastOwner => E_LAST_OWNER,
        MemberError::Full | MemberError::RateLimited | MemberError::Durable(_) => E_OTHER,
    }
}

/// Take `person` out of their rooms, or with `dry_run` only work out what it means that they leave.
fn leaves<L: AppendLog>(
    accounts: &AccountStore<L>,
    rooms: &mut DurableServer,
    person: &str,
    successor: Option<&str>,
    dry_run: bool,
    now_ms: u64,
) -> Result<Farewell, u16> {
    // As the command has it: with `authorizer`, somebody it refused owns nothing.
    let known = Accounts { store: accounts, authorizer: true };
    let left = rooms.leave_every_room(person, successor, &known, dry_run, now_ms).map_err(|_| E_OTHER)?;
    let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
    Ok(Farewell {
        devices: count(accounts.devices_of(person).iter().filter(|device| !device.revoked).count()),
        rooms: count(left.rooms),
        conversations: count(left.conversations),
        more: left.handed.len().max(left.kept.len()) > MAX_NAMED,
        handed: left.handed.iter().take(MAX_NAMED).map(|(room, owner)| (rooms.called_outside(room), owner.clone())).collect(),
        kept: left.kept.iter().take(MAX_NAMED).map(|room| rooms.called_outside(room)).collect(),
    })
}

/// Those whose address contains `contains`, after the address `after`, services left out.
fn people<L: AppendLog>(accounts: &AccountStore<L>, asking: &Asking<'_>, contains: &str, after: &str) -> AdminAnswer {
    let contains = contains.trim().to_lowercase();
    let mut all: Vec<&str> = accounts.emails().chain(accounts.expected()).chain(accounts.all_invited()).collect();
    all.retain(|address| *address > after && address.contains(&contains) && service::name_of(address).is_none());
    all.sort_unstable();
    all.dedup();
    let listed = |address: &&str| {
        let devices = accounts.own_devices(address, asking.now_ms).len();
        let standing = match (accounts.person(address).is_some(), devices) {
            (false, _) => Standing::ToCome,
            (true, 0) => Standing::NoDevice,
            (true, _) => Standing::Active,
        };
        Listed {
            address: (*address).to_owned(),
            standing,
            devices: u16::try_from(devices).unwrap_or(u16::MAX),
            moderator: accounts.moderates(address, asking.authorizer),
            administrator: accounts.administers(address, asking.authorizer),
        }
    };
    AdminAnswer::People { people: all.iter().take(MAX_LISTED).map(listed).collect(), more: all.len() > MAX_LISTED }
}

/// The frames answering request `id`.
pub fn frames(id: u32, done: &Administered) -> Result<Vec<u8>, CodecError> {
    let (response, follows) = match done {
        Administered::Answer(answer) => {
            let count = match answer {
                AdminAnswer::People { people, .. } => people.len(),
                AdminAnswer::Rooms { rooms, .. } => rooms.len(),
                AdminAnswer::RoomPeople { people, .. } => people.len(),
                AdminAnswer::Invitation(_)
                | AdminAnswer::Farewell(_)
                | AdminAnswer::Kept(_)
                | AdminAnswer::Look(_)
                | AdminAnswer::Rules(_)
                | AdminAnswer::Groups(_) => 1,
            };
            (Response::Ok { cursor: count as u64 }, Some(encode_administration(id, answer)?))
        }
        Administered::Devices(devices) => (Response::Ok { cursor: devices.len() as u64 }, Some(encode_devices(id, devices)?)),
        Administered::Done(changed) => (Response::Ok { cursor: *changed }, None),
        Administered::Refused(code) => (Response::Error { code: *code, detail: "that was not done".to_owned() }, None),
    };
    let mut out = Vec::new();
    for payload in [Some(encode_response(id, &response)?), follows].into_iter().flatten() {
        out.extend(frame::encode(&payload).map_err(|_| CodecError::FieldLength)?);
    }
    Ok(out)
}
