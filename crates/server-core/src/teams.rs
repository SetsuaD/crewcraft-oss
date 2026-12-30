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
//! A channel with the people of its whole team can be shared with other teams (task T539): everyone in any of them is in it,
//! with the highest role they have in one, but nobody leads it who does not lead the team it was made in. That one is still
//! the channel's team for its name, for archiving it and for adding people to it; `Teams::shared` has the others.
//!
//! A new team can start with channels like those another has now (task T556, `channels_like`): their names, topics and rules, and
//! none of what is in them. They and the team are one record.
//!
//! A team is archived and restored in its General room, as any room is (`room_details`), and `archive_channels` does the
//! same to every channel (task T538).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crewcraft_proto::members::MemberRole;
use crewcraft_proto::new_room::MAX_ROOM_NAME;
use crewcraft_proto::room_details::Detail;
use crewcraft_proto::teams::{ChannelKind, MAX_SHARED_WITH, SharedChannel, Team, TeamAsk};

use crate::durable::{DurableError, DurableServer};
use crate::members::MAX_ROOM_MEMBERS;
use crate::new_room::{MAX_ROOMS_A_DAY, NewRoomError, People, count_in_last_day};
use crate::op::{NewChannel, Op};
use crate::room::Role;
use crate::room_details;
use crate::room_name::{self, NameError};
use crate::server::{Server, ServerError};
use crate::service;

/// The most channels a team has, General, archived ones and those shared with it among them.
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
    /// The team of each channel: the one it was made in.
    by_room: HashMap<String, String>,
    /// The other teams of each shared channel (task T539).
    shared: BTreeMap<String, BTreeSet<String>>,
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

    /// The short names of the teams whose people are in the channel `room`, the one it was made in first. Of a private
    /// channel, the team they are some of.
    fn teams_of<'a>(&'a self, room: &str) -> impl Iterator<Item = &'a String> + use<'a> {
        self.by_room.get(room).into_iter().chain(self.shared.get(room).into_iter().flatten())
    }

    /// Every channel of `team`, those shared with it last.
    fn channels<'a>(&'a self, team: &'a str) -> impl Iterator<Item = &'a String> {
        let own = self.teams.get(team).into_iter().flat_map(|kept| std::iter::once(&kept.general).chain(&kept.others));
        own.chain(self.shared.iter().filter(move |(_, teams)| teams.contains(team)).map(|(room, _)| room))
    }

    /// The short name of the team whose General room `slug` is.
    fn led_from(&self, slug: &str) -> Option<&String> {
        let team = self.by_room.get(slug)?;
        self.teams.get(team).filter(|kept| kept.general == slug).map(|_| team)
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

/// `slug`, and when it is the General room of a team, the channels `person` leaves with it: not those another of their teams
/// is in (task T539).
pub(crate) fn left_with(server: &Server, slug: &str, person: &str) -> Vec<String> {
    let teams = &server.teams;
    let stays = |room: &str| {
        let others = teams.teams_of(room).filter_map(|team| teams.teams.get(team)).filter(|kept| kept.general != slug);
        others.into_iter().any(|kept| server.room(&kept.general).is_ok_and(|room| room.role(person).is_some()))
    };
    let channels = teams.led_from(slug).into_iter().flat_map(|team| teams.channels(team)).filter(|room| *room != slug && !stays(room));
    std::iter::once(slug.to_owned()).chain(channels.cloned()).collect()
}

/// Whether `slug` is the General room of a team that shares a channel which has no place for `person`, who would be in it
/// with the team.
pub(crate) fn full_with(server: &Server, slug: &str, person: &str) -> bool {
    let teams = &server.teams;
    let channels = teams.led_from(slug).into_iter().flat_map(|team| teams.channels(team));
    let full = |room: &String| server.room(room).is_ok_and(|room| room.role(person).is_none() && room.members().len() >= MAX_ROOM_MEMBERS);
    channels.filter(|room| teams.shared.contains_key(*room)).any(full)
}

/// `slug`, and when it is the General room of a team, the channels that are archived with it.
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

/// Whether another channel of a team of `slug` has the name `name`, whatever the case. False for a room of no team.
pub(crate) fn name_taken(server: &Server, slug: &str, name: &str) -> bool {
    server.teams.teams_of(slug).any(|team| has_channel(server, team, name, slug))
}

/// Whether `team` has a channel other than `but` with the name `name`, whatever the case.
fn has_channel(server: &Server, team: &str, name: &str, but: &str) -> bool {
    let has = |room: &String| room != but && server.room_name(room).is_some_and(|has| has.to_lowercase() == name.to_lowercase());
    server.teams.channels(team).any(has)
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

/// The people of `team`, with their roles in it.
fn people_of(server: &Server, team: &str) -> BTreeMap<String, Role> {
    let general = server.teams.teams.get(team).and_then(|kept| server.room(&kept.general).ok());
    let members = general.map(|room| room.members()).unwrap_or_default();
    members.into_iter().filter(|(person, _)| service::name_of(person).is_none()).collect()
}

/// The people the channel `room` has when these are its teams, the one it was made in first. Whoever is in more than one has
/// the highest of their roles, and that of a leader of another team is a member's.
fn people_among<'a>(server: &Server, mut teams: impl Iterator<Item = &'a String>) -> BTreeMap<String, Role> {
    let mut people = teams.next().map(|team| people_of(server, team)).unwrap_or_default();
    for (person, role) in teams.flat_map(|team| people_of(server, team)) {
        let role = role.min(Role::Member);
        people.entry(person).and_modify(|has| *has = role.max(*has)).or_insert(role);
    }
    people
}

/// Give the channels of the team whose General room is `slug` the people that room has now, with their roles. Any other
/// room is left as it is. A private channel keeps its own people and roles, without those who are not in that room, and a
/// shared one has the people of its other teams too.
pub(crate) fn follow(server: &mut Server, slug: &str) {
    let Some(team) = server.teams.led_from(slug) else { return };
    let channels: Vec<String> = server.teams.channels(team).filter(|room| *room != slug).cloned().collect();
    let people = people_of(server, team);
    for room in channels {
        if server.teams.shared.contains_key(&room) {
            let people = people_among(server, server.teams.teams_of(&room));
            server.copy_people(&room, &people);
        } else if kind_of(server, &room) == Some(ChannelKind::Private) {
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
        // A shared channel is listed once, under the first of its teams that the person is in.
        let mut mine = server.teams.teams_of(room).filter_map(|team| {
            let (short, kept) = server.teams.teams.get_key_value(team)?;
            Some((short, kept, server.room(&kept.general).ok()?.role(user)?))
        });
        let Some((short, kept, role)) = mine.next() else { continue };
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

/// Those of the `listed` rooms that are channels of several teams (task T539), in their order.
pub(crate) fn shared(server: &Server, listed: &[String]) -> Vec<SharedChannel> {
    let name = |team: &String| Some((team.clone(), server.teams.teams.get(team)?.name.clone()));
    let shared = listed.iter().filter(|room| server.teams.shared.contains_key(*room));
    shared.map(|room| SharedChannel { room: room.clone(), teams: server.teams.teams_of(room).filter_map(name).collect() }).collect()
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
    /// The team is archived, and takes no channel until it is restored (task T538). Or the channel to share is.
    Archived,
    /// The room is not a channel with the people of a whole team, and only such a one is shared (task T539).
    Fixed,
    /// More people than a room has place for are in the channel's teams (task T539).
    Full,
    /// The asker made as many teams or channels in the last day as one person may, or the team has `MAX_CHANNELS`, or the
    /// channel is shared with `MAX_SHARED_WITH`.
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
        Op::TeamLike { owner, name, people, channels, now_ms } => {
            let made = create(server, &owner, &name, &people, now_ms).and_then(|general| fill(server, &general, &owner, &channels, now_ms));
            made.map(|()| None).map_err(|_| ())
        }
        Op::TeamChannel { team, actor, name, now_ms } => add_channel(server, &team, &actor, &name, false, now_ms).map(|_| None).map_err(|_| ()),
        Op::PrivateChannel { team, actor, name, now_ms } => add_channel(server, &team, &actor, &name, true, now_ms).map(|_| None).map_err(|_| ()),
        Op::ShareChannel { room, team, actor, on, .. } => share(server, &room, &team, &actor, on).map(|_| None).map_err(|_| ()),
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

/// Give the team that was just made with the General room `general` the `channels` of one `TeamLike` record, of which the first
/// is what General itself gets. One line in General says how many there are, not whose they were.
fn fill(server: &mut Server, general: &str, actor: &str, channels: &[NewChannel], now_ms: u64) -> Result<(), ServerError> {
    let team = server.teams.led_from(general).ok_or(ServerError::NoSuchRoom)?.clone();
    for (number, channel) in channels.iter().enumerate() {
        let room = if number == 0 { general.to_owned() } else { new_channel(server, &team, actor, &channel.name, false, now_ms)? };
        for (what, text) in [(Detail::Topic, &channel.topic), (Detail::Posting, &channel.posting)] {
            if !text.is_empty() {
                room_details::describe(server, &room, actor, what, text)?;
            }
        }
    }
    let line = match channels.len() {
        0 | 1 => return Ok(()),
        2 => format!("{actor} made the team with one more channel."),
        count => format!("{actor} made the team with {} more channels.", count - 1),
    };
    server.room_line(general, actor, &line).map(drop)
}

/// Add the channel one `TeamChannel` record describes, with the team's people, and return it. General says so. Or the
/// `private` one a `PrivateChannel` record does: with only `actor` in it, and General does not say so.
fn add_channel(server: &mut Server, team: &str, actor: &str, name: &str, private: bool, now_ms: u64) -> Result<String, ServerError> {
    let room = new_channel(server, team, actor, name, private, now_ms)?;
    if !private {
        let general = server.teams.teams.get(team).ok_or(ServerError::NoSuchRoom)?.general.clone();
        server.room_line(&general, actor, &format!("{actor} added the channel {name}."))?;
    }
    Ok(room)
}

/// The same, and General does not say so.
fn new_channel(server: &mut Server, team: &str, actor: &str, name: &str, private: bool, now_ms: u64) -> Result<String, ServerError> {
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
    }
    server.teams.added.entry(actor.to_owned()).or_default().push(now_ms);
    Ok(room)
}

/// Let everyone in `team` into the channel `room`, or no longer, as one `ShareChannel` record says, and return the cursor of the
/// line in the channel that says so. General of `team` has one too.
fn share(server: &mut Server, room: &str, team: &str, actor: &str, on: bool) -> Result<u64, ServerError> {
    let kept = server.teams.teams.get(team).ok_or(ServerError::NoSuchRoom)?;
    let (general, name) = (kept.general.clone(), kept.name.clone());
    let channel = full_name(server, room).ok_or(ServerError::NoSuchRoom)?;
    let with = server.teams.shared.entry(room.to_owned()).or_default();
    if on {
        with.insert(team.to_owned());
    } else {
        with.remove(team);
    }
    if with.is_empty() {
        server.teams.shared.remove(room);
    }
    let people = people_among(server, server.teams.teams_of(room));
    server.copy_people(room, &people);
    let shared = if on { "shared" } else { "stopped sharing" };
    server.room_line(&general, actor, &format!("{actor} {shared} the channel {channel} with this team."))?;
    server.room_line(room, actor, &format!("{actor} {shared} this channel with the team {name}."))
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
    /// there are. Sharing a channel has its own: `share_channel`.
    pub fn team(&mut self, actor: &str, ask: &TeamAsk, known: &dyn People, now_ms: u64) -> Result<Done, TeamError> {
        self.check_alive().map_err(TeamError::Durable)?;
        match ask {
            TeamAsk::Create { name, people } => self.create_team(actor, name, people, None, (known, now_ms)),
            TeamAsk::CreateLike { name, people, like } => {
                let channels = self.channels_like(actor, like, now_ms)?;
                self.create_team(actor, name, people, Some(channels), (known, now_ms))
            }
            TeamAsk::AddChannel { team, name, private } => self.add_channel(actor, team, name, *private, now_ms),
            TeamAsk::Rename { team, name } => self.rename_team(actor, team, name, now_ms),
            TeamAsk::Share { room, team, on } => self.share_channel(actor, room, team, *on, now_ms),
        }
    }

    fn create_team(
        &mut self,
        owner: &str,
        name: &str,
        people: &[String],
        channels: Option<Vec<NewChannel>>,
        (known, now_ms): (&dyn People, u64),
    ) -> Result<Done, TeamError> {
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
        let owner = owner.to_owned();
        let record = match channels {
            Some(channels) => {
                fill(&mut self.server, &general, &owner, &channels, now_ms).map_err(refused)?;
                Op::TeamLike { owner, name, people, channels, now_ms }
            }
            None => Op::Team { owner, name, people, now_ms },
        };
        self.record(&record).map_err(TeamError::Durable)?;
        Ok(Done::Made(general))
    }

    /// The channels a team like the team `like` starts with (task T556): one of the same name, topic and rule for each that
    /// `like` has, General first. Not the private ones, nor those of other teams it is let into; and not the archived ones,
    /// unless `like` is archived itself. `actor` is in `like` (`NoSuchTeam` otherwise), and the channels count as added by
    /// them that day.
    fn channels_like(&mut self, actor: &str, like: &str, now_ms: u64) -> Result<Vec<NewChannel>, TeamError> {
        let kept = self.server.teams.teams.get(like).ok_or(TeamError::NoSuchTeam)?;
        let general = self.server.room(&kept.general).map_err(|_| TeamError::NoSuchTeam)?;
        general.role(actor).ok_or(TeamError::NoSuchTeam)?;
        let away = general.is_put_away();
        let copied = |room: &String| {
            let from = self.server.room(room).ok().filter(|from| away || !from.is_put_away())?;
            let posting = from.rule_for(actor).posting.text().to_owned();
            Some(NewChannel { name: self.server.room_name(room)?.to_owned(), topic: self.server.room_topic(room).to_owned(), posting })
        };
        let channels: Vec<_> = std::iter::once(&kept.general).chain(kept.others.difference(&kept.private)).filter_map(copied).collect();
        let added = count_in_last_day(&mut self.server.teams.added, actor, now_ms);
        if added + channels.len().saturating_sub(1) > MAX_CHANNELS_A_DAY { Err(TeamError::TooMany) } else { Ok(channels) }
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
        let full = self.server.teams.channels(team).count() >= MAX_CHANNELS;
        if full || count_in_last_day(&mut self.server.teams.added, actor, now_ms) >= MAX_CHANNELS_A_DAY {
            return Err(TeamError::TooMany);
        }
        let room = add_channel(&mut self.server, team, actor, &name, private, now_ms).map_err(refused)?;
        let (team, actor) = (team.to_owned(), actor.to_owned());
        let record = if private { Op::PrivateChannel { team, actor, name, now_ms } } else { Op::TeamChannel { team, actor, name, now_ms } };
        self.record(&record).map_err(TeamError::Durable)?;
        Ok(Done::Made(room))
    }

    /// Let everyone in `team` into the channel `room` of another team, or no longer (task T539). Checks, in order: `actor` is in
    /// the channel; it has the people of a whole team; `actor` leads both teams, or, to stop, one of them; neither the channel nor
    /// `team` is archived; the numbers; the channel's name is free in `team`; everyone has a place; and `actor`'s message bucket.
    /// Whoever is in it no longer is out of its call at once, and the guest links of the meetings they made there close.
    fn share_channel(&mut self, actor: &str, room: &str, team: &str, on: bool, now_ms: u64) -> Result<Done, TeamError> {
        let teams = &self.server.teams;
        let channel = self.server.room(room).map_err(|_| TeamError::NoSuchTeam)?;
        let leads_here = channel.role(actor).ok_or(TeamError::NoSuchTeam)? >= Role::Admin;
        if kind_of(&self.server, room) != Some(ChannelKind::Whole) {
            return Err(TeamError::Fixed);
        }
        let is = teams.teams_of(room).any(|has| has == team);
        let leads_there = self.managed(actor, team);
        let mut left = Vec::new();
        if on {
            let general = leads_there?;
            if !leads_here {
                return Err(TeamError::NotAllowed);
            }
            if is {
                return Ok(Done::At(channel.head()));
            }
            if channel.is_put_away() || self.server.room(&general).is_ok_and(|room| room.is_put_away()) {
                return Err(TeamError::Archived);
            }
            if teams.teams_of(room).count() > MAX_SHARED_WITH || teams.channels(team).count() >= MAX_CHANNELS {
                return Err(TeamError::TooMany);
            }
            if has_channel(&self.server, team, self.server.room_name(room).unwrap_or_default(), room) {
                return Err(TeamError::NameTaken);
            }
            let new = people_of(&self.server, team).into_keys().filter(|person| channel.role(person).is_none()).count();
            if channel.members().len() + new > MAX_ROOM_MEMBERS {
                return Err(TeamError::Full);
            }
        } else {
            if !leads_here && leads_there.is_err() {
                return Err(TeamError::NotAllowed);
            }
            // The team it was made in keeps it.
            if !is || teams.by_room.get(room).is_some_and(|home| home == team) {
                return Ok(Done::At(channel.head()));
            }
            let stay = people_among(&self.server, teams.teams_of(room).filter(|has| *has != team));
            left.extend(people_of(&self.server, team).into_keys().filter(|person| !stay.contains_key(person)));
        }
        if !self.server.take_token(actor, now_ms) {
            return Err(TeamError::RateLimited);
        }
        for person in &left {
            self.close_guest_links_of(room, person, person, now_ms).map_err(TeamError::Durable)?;
        }
        let cursor = share(&mut self.server, room, team, actor, on).map_err(refused)?;
        let record = Op::ShareChannel { room: room.to_owned(), team: team.to_owned(), actor: actor.to_owned(), on, now_ms };
        self.record(&record).map_err(TeamError::Durable)?;
        if !left.is_empty() {
            self.sweep_calls(0).map_err(TeamError::Durable)?;
        }
        Ok(Done::At(cursor))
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
