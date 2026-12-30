//! Teams and their channels (task T533, REQUIREMENTS 2.2 "Teams and channels").
//!
//! Owns: `Teams`, which rooms are channels of which team (kept in `server::Server`), making a team, adding a channel and
//! naming a team (`DurableServer::team`) with the replay of their records (`replay`, called by `DurableServer::open`), and
//! `follow`, which gives a team's channels the people of its General room. Called by `connection`; by `server`, after
//! every change to who is in a room; and by `members`, `room_details` and `leaving`, for what a channel does not allow.
//! The wire is `crewcraft_proto::teams`.
//!
//! A team has no list of people of its own: they are the people of its General room, and membership of each room stays
//! the one check that lets somebody read or write. `follow` makes every other channel's people equal to General's. It
//! runs inside the change to General, live and on replay alike, so nobody can leave a team and stay in a channel. Service
//! accounts are put in one room at a time and are nobody's team mates: `follow` neither copies nor removes them.
//!
//! A private channel (task T536) has people of its own, who are changed there as in any room. `follow` takes out of it
//! whoever is not in the team any more, and gives it another owner when that was its last. Only people of the team are put
//! in it (`outside`). Nobody else is told that it is there, except that its name is taken, or that a call in it keeps the
//! team from being archived.
//!
//! A team is archived and restored in its General room, as any room is (`room_details`), and `archive_channels` does the
//! same to every channel (task T538).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crewcraft_proto::members::MemberRole;
use crewcraft_proto::new_room::MAX_ROOM_NAME;
use crewcraft_proto::teams::{ChannelKind, Team, TeamAsk};

use crate::durable::{DurableError, DurableServer};
use crate::new_room::{MAX_ROOMS_A_DAY, NewRoomError, People, count_in_last_day};
use crate::op::Op;
use crate::room::Role;
use crate::room_name::{self, NameError};
use crate::server::{Server, ServerError};
use crate::service;

/// The most channels a team has, General and archived ones among them.
pub const MAX_CHANNELS: usize = 100;
/// The most channels one person adds in a day, in all teams. Every one appears in the room list of everyone in the team.
pub const MAX_CHANNELS_A_DAY: usize = 200;
/// The name of the channel every team has.
pub const GENERAL: &str = "General";

/// Which rooms are channels of which team.
#[derive(Debug, Default)]
pub(crate) struct Teams {
    /// By short name.
    teams: BTreeMap<String, Kept>,
    /// The team of each channel.
    by_room: HashMap<String, String>,
    /// When each person added their channels of the last day.
    added: HashMap<String, Vec<u64>>,
}

#[derive(Debug)]
struct Kept {
    name: String,
    general: String,
    /// The other channels.
    others: BTreeSet<String>,
    /// Those of `others` that have people of their own.
    private: BTreeSet<String>,
}

impl Kept {
    fn kind(&self, room: &str) -> ChannelKind {
        match room {
            room if room == self.general => ChannelKind::General,
            room if self.private.contains(room) => ChannelKind::Private,
            _ => ChannelKind::Whole,
        }
    }
}

impl Teams {
    fn of(&self, room: &str) -> Option<&Kept> {
        self.teams.get(self.by_room.get(room)?)
    }
}

/// Which channel of a team the room `slug` is; `None` for a room of no team.
pub(crate) fn kind_of(server: &Server, slug: &str) -> Option<ChannelKind> {
    server.teams.of(slug).map(|kept| kept.kind(slug))
}

/// The General room of the team whose channel `slug` is, when its people are changed there and not in `slug`.
pub fn general_of<'a>(server: &'a Server, slug: &str) -> Option<&'a str> {
    server.teams.of(slug).filter(|kept| kept.kind(slug) == ChannelKind::Whole).map(|kept| kept.general.as_str())
}

/// The General room of the team whose private channel `slug` is, when `person` is not in the team and so cannot be put in
/// the channel. A service account is in no team, and can.
pub fn outside<'a>(server: &'a Server, slug: &str, person: &str) -> Option<&'a str> {
    let general = server.teams.of(slug).filter(|kept| kept.kind(slug) == ChannelKind::Private)?.general.as_str();
    let in_team = server.room(general).is_ok_and(|room| room.role(person).is_some());
    (!in_team && service::name_of(person).is_none()).then_some(general)
}

/// `slug`, and when it is the General room of a team, the channels that whoever leaves it leaves too.
pub(crate) fn with_followers(server: &Server, slug: &str) -> Vec<String> {
    let kept = server.teams.of(slug).filter(|kept| kept.general == slug);
    std::iter::once(slug.to_owned()).chain(kept.into_iter().flat_map(|kept| kept.others.iter().cloned())).collect()
}

/// Archive every other channel of the team whose General room is `slug` with it, or restore those that nobody archived on
/// their own. Any other room is left as it is.
pub(crate) fn archive_channels(server: &mut Server, slug: &str, away: bool) {
    for room in with_followers(server, slug).into_iter().skip(1) {
        server.away_with_team(&room, away);
    }
}

/// Whether another channel of the team of `slug` has the name `name`, whatever the case. False for a room of no team.
pub(crate) fn name_taken(server: &Server, slug: &str, name: &str) -> bool {
    let Some(kept) = server.teams.of(slug) else { return false };
    let has = |room: &String| room != slug && server.room_name(room).is_some_and(|has| has.to_lowercase() == name.to_lowercase());
    has(&kept.general) || kept.others.iter().any(has)
}

/// What comes before a channel's name where the team is not shown beside it.
fn prefix(kept: &Kept) -> String {
    format!("{} / ", kept.name)
}

/// The name of the room `slug` for whoever is not shown the teams: a channel's has its team's before it, unless the two
/// would not fit where a room's name goes. `None` when there is no such room.
pub(crate) fn full_name(server: &Server, slug: &str) -> Option<String> {
    let name = server.room_name(slug)?;
    let full = server.teams.of(slug).map(|kept| prefix(kept) + name).filter(|full| full.len() <= MAX_ROOM_NAME);
    Some(full.unwrap_or_else(|| name.to_owned()))
}

/// `text` without what `full_name` puts before a channel's name: an app that is not shown the teams sends it back when a
/// person renames the channel there.
pub(crate) fn own_name<'a>(server: &Server, slug: &str, text: &'a str) -> &'a str {
    server.teams.of(slug).and_then(|kept| text.strip_prefix(&prefix(kept))).unwrap_or(text)
}

/// Give the channels of the team whose General room is `slug` the people that room has now, with their roles. Any other
/// room is left as it is. A private channel keeps its own people and roles, without those who are not in that room.
pub(crate) fn follow(server: &mut Server, slug: &str) {
    let team = server.teams.of(slug).filter(|kept| kept.general == slug);
    let Some((others, private)) = team.map(|kept| (kept.others.clone(), kept.private.clone())) else { return };
    let Ok(general) = server.room(slug) else { return };
    let people: BTreeMap<String, Role> = general.members().into_iter().filter(|(person, _)| service::name_of(person).is_none()).collect();
    for room in others {
        if private.contains(&room) {
            let (own, next) = staying(server, &room, &people);
            server.copy_people(&room, &own);
            if let Some(next) = next {
                let _ = server.room_line(&room, &next, &format!("{next} is now an owner: the last one left the team."));
            }
        } else {
            server.copy_people(&room, &people);
        }
    }
}

/// The people of the private channel `room` who are in the `team`, with their roles in the channel. When its last owner is
/// not among them, the first by address of those with the highest role is the owner, and returned; a guest never is.
fn staying(server: &Server, room: &str, team: &BTreeMap<String, Role>) -> (BTreeMap<String, Role>, Option<String>) {
    let members = server.room(room).map(|room| room.members()).unwrap_or_default();
    let mut own: BTreeMap<String, Role> = members.into_iter().filter(|(person, _)| team.contains_key(person)).collect();
    let first = |role: Role| own.iter().find(|(_, has)| **has == role).map(|(person, _)| person.clone());
    let next = if first(Role::Owner).is_some() { None } else { first(Role::Admin).or_else(|| first(Role::Member)) };
    own.extend(next.clone().map(|person| (person, Role::Owner)));
    (own, next)
}

/// The teams `user` is in, with those of the `listed` rooms that are their channels: General first, then by name.
pub(crate) fn of(server: &Server, user: &str, listed: &[String]) -> Vec<Team> {
    let mut teams: BTreeMap<&str, Team> = BTreeMap::new();
    for room in listed {
        let Some((short, kept)) = server.teams.by_room.get(room).and_then(|team| server.teams.teams.get_key_value(team)) else { continue };
        let Some(role) = server.room(&kept.general).ok().and_then(|general| general.role(user)) else { continue };
        let team = || Team { team: short.clone(), name: kept.name.clone(), role: wire(role), channels: Vec::new() };
        teams.entry(short).or_insert_with(team).channels.push((room.clone(), kept.kind(room)));
    }
    for team in teams.values_mut() {
        team.channels.sort_by_cached_key(|(room, kind)| {
            (*kind != ChannelKind::General, server.room_name(room).unwrap_or_default().to_lowercase(), room.clone())
        });
    }
    teams.into_values().collect()
}

fn wire(role: Role) -> MemberRole {
    match role {
        Role::Guest => MemberRole::Guest,
        Role::Member => MemberRole::Member,
        Role::Admin => MemberRole::Admin,
        Role::Owner => MemberRole::Owner,
    }
}

/// Why a team was not made or changed. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamError {
    /// No such team, or the asker is not in it.
    NoSuchTeam,
    /// The asker is not an admin or an owner of the team.
    NotAllowed,
    BadName(NameError),
    /// Another channel of the team has this name.
    NameTaken,
    /// Someone named is not one of the server's people.
    NoSuchPerson,
    /// The team is archived, and takes no channel until it is restored (task T538).
    Archived,
    /// The asker made as many teams or channels in the last day as one person may, or the team has `MAX_CHANNELS`.
    TooMany,
    /// The asker's message bucket is empty.
    RateLimited,
    /// The journal failed (the server is then poisoned), or the server refused what the checks let through.
    Durable(DurableError),
}

/// What a request of a team did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    /// It made this room: a team's General room, or the channel.
    Made(String),
    /// The cursor of the line it wrote in General, or that room's head when there was nothing to change.
    At(u64),
}

/// Apply a team's record at start-up, as the change that wrote it did: `None` once applied, any other record handed back
/// untouched. `Err` means the journal does not match (corrupt).
pub(crate) fn replay(server: &mut Server, op: Op) -> Result<Option<Op>, ()> {
    match op {
        Op::Team { owner, name, people, now_ms } => create(server, &owner, &name, &people, now_ms).map(|_| None).map_err(|_| ()),
        Op::TeamChannel { team, actor, name, now_ms } => add_channel(server, &team, &actor, &name, false, now_ms).map(|_| None).map_err(|_| ()),
        Op::PrivateChannel { team, actor, name, now_ms } => add_channel(server, &team, &actor, &name, true, now_ms).map(|_| None).map_err(|_| ()),
        Op::TeamName { team, actor, name, .. } => rename(server, &team, &actor, &name).map(|_| None).map_err(|_| ()),
        other => Ok(Some(other)),
    }
}

/// Make the team one `Team` record describes, and return its General room.
fn create(server: &mut Server, owner: &str, name: &str, people: &[String], now_ms: u64) -> Result<String, ServerError> {
    let short = room_name::first_free(&room_name::slug(name), |slug| server.teams.teams.contains_key(slug));
    let general = server.free_slug(&room_name::slug(&format!("{short} {GENERAL}")));
    server.create_room_as(&general, owner, GENERAL)?;
    for person in people {
        server.add_member(&general, owner, person, Role::Member)?;
    }
    server.rooms_made.entry(owner.to_owned()).or_default().push(now_ms);
    server.teams.by_room.insert(general.clone(), short.clone());
    server.teams.teams.insert(short, Kept { name: name.to_owned(), general: general.clone(), others: BTreeSet::new(), private: BTreeSet::new() });
    Ok(general)
}

/// Add the channel one `TeamChannel` record describes, with the team's people, and return it. General says so. Or the
/// `private` one a `PrivateChannel` record does: with only `actor` in it, and General does not say so.
fn add_channel(server: &mut Server, team: &str, actor: &str, name: &str, private: bool, now_ms: u64) -> Result<String, ServerError> {
    let general = server.teams.teams.get(team).ok_or(ServerError::NoSuchRoom)?.general.clone();
    let room = server.free_slug(&room_name::slug(&format!("{team} {name}")));
    server.create_room_as(&room, actor, name)?;
    if let Some(kept) = server.teams.teams.get_mut(team) {
        kept.others.insert(room.clone());
        kept.private.extend(private.then(|| room.clone()));
    }
    server.teams.by_room.insert(room.clone(), team.to_owned());
    if !private {
        follow(server, &general);
        server.room_line(&general, actor, &format!("{actor} added the channel {name}."))?;
    }
    server.teams.added.entry(actor.to_owned()).or_default().push(now_ms);
    Ok(room)
}

/// Give the team the name one `TeamName` record has, and return the cursor of the line in General that says so.
fn rename(server: &mut Server, team: &str, actor: &str, name: &str) -> Result<u64, ServerError> {
    let kept = server.teams.teams.get_mut(team).ok_or(ServerError::NoSuchRoom)?;
    name.clone_into(&mut kept.name);
    let general = kept.general.clone();
    server.room_line(&general, actor, &format!("{actor} renamed the team to {name}."))
}

/// The name as a team or a channel will have it.
fn cleaned(name: &str) -> Result<String, TeamError> {
    if name.chars().any(crewcraft_proto::room_details::hidden) {
        return Err(TeamError::BadName(NameError::ControlCharacter));
    }
    room_name::validate(name).map_err(TeamError::BadName)
}

fn refused(error: ServerError) -> TeamError {
    TeamError::Durable(DurableError::Server(error))
}

impl DurableServer {
    /// Do what `actor` asks of a team. A team is made as a group room is (`create_group`), and counts as one of the rooms
    /// `actor` made that day. For the others the checks are, in order: `actor` is in the team (`NoSuchTeam` otherwise,
    /// exactly as for a team that does not exist); they are an admin or an owner of it; the name; that a team which gets a channel is not archived; and how many
    /// there are.
    pub fn team(&mut self, actor: &str, ask: &TeamAsk, known: &dyn People, now_ms: u64) -> Result<Done, TeamError> {
        self.check_alive().map_err(TeamError::Durable)?;
        match ask {
            TeamAsk::Create { name, people } => self.create_team(actor, name, people, known, now_ms),
            TeamAsk::AddChannel { team, name, private } => self.add_channel(actor, team, name, *private, now_ms),
            TeamAsk::Rename { team, name } => self.rename_team(actor, team, name, now_ms),
        }
    }

    fn create_team(&mut self, owner: &str, name: &str, people: &[String], known: &dyn People, now_ms: u64) -> Result<Done, TeamError> {
        let name = cleaned(name)?;
        let people = crate::new_room::others(owner, people, known).map_err(|error| match error {
            NewRoomError::BadName(error) => TeamError::BadName(error),
            NewRoomError::NoSuchPerson => TeamError::NoSuchPerson,
            NewRoomError::TooMany => TeamError::TooMany,
            NewRoomError::Durable(error) => TeamError::Durable(error),
        })?;
        if count_in_last_day(&mut self.server.rooms_made, owner, now_ms) >= MAX_ROOMS_A_DAY {
            return Err(TeamError::TooMany);
        }
        let general = create(&mut self.server, owner, &name, &people, now_ms).map_err(refused)?;
        self.record(&Op::Team { owner: owner.to_owned(), name, people, now_ms }).map_err(TeamError::Durable)?;
        Ok(Done::Made(general))
    }

    /// The General room of `team`, once `actor` may change the team.
    fn managed(&self, actor: &str, team: &str) -> Result<String, TeamError> {
        let general = &self.server.teams.teams.get(team).ok_or(TeamError::NoSuchTeam)?.general;
        let role = self.server.room(general).ok().and_then(|room| room.role(actor)).ok_or(TeamError::NoSuchTeam)?;
        if role < Role::Admin { Err(TeamError::NotAllowed) } else { Ok(general.clone()) }
    }

    fn add_channel(&mut self, actor: &str, team: &str, name: &str, private: bool, now_ms: u64) -> Result<Done, TeamError> {
        let general = self.managed(actor, team)?;
        let name = cleaned(name)?;
        if self.server.room(&general).is_ok_and(|room| room.is_put_away()) {
            return Err(TeamError::Archived);
        }
        if name.to_lowercase() == GENERAL.to_lowercase() || name_taken(&self.server, &general, &name) {
            return Err(TeamError::NameTaken);
        }
        let full = with_followers(&self.server, &general).len() >= MAX_CHANNELS;
        if full || count_in_last_day(&mut self.server.teams.added, actor, now_ms) >= MAX_CHANNELS_A_DAY {
            return Err(TeamError::TooMany);
        }
        let room = add_channel(&mut self.server, team, actor, &name, private, now_ms).map_err(refused)?;
        let (team, actor) = (team.to_owned(), actor.to_owned());
        let record = if private { Op::PrivateChannel { team, actor, name, now_ms } } else { Op::TeamChannel { team, actor, name, now_ms } };
        self.record(&record).map_err(TeamError::Durable)?;
        Ok(Done::Made(room))
    }

    fn rename_team(&mut self, actor: &str, team: &str, name: &str, now_ms: u64) -> Result<Done, TeamError> {
        let general = self.managed(actor, team)?;
        let name = cleaned(name)?;
        if self.server.teams.teams.get(team).is_some_and(|kept| kept.name == name) {
            return Ok(Done::At(self.server.room(&general).map_or(0, |room| room.head())));
        }
        if !self.server.take_token(actor, now_ms) {
            return Err(TeamError::RateLimited);
        }
        let cursor = rename(&mut self.server, team, actor, &name).map_err(refused)?;
        let record = Op::TeamName { team: team.to_owned(), actor: actor.to_owned(), name, now_ms };
        self.record(&record).map_err(TeamError::Durable)?;
        Ok(Done::At(cursor))
    }
}
