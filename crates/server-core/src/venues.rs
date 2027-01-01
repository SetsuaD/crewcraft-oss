//! Places to meet, such as the meeting rooms of an office, and which meetings have one (docs/MEETINGS.md, task T648; the wire is
//! `crewcraft_proto::venues`).
//!
//! Owns: `Venues`, a field of `meetings::Meetings`; `DurableServer::venues/add_venue/change_venue/remove_venue`, for
//! administrators; `book_venue`, `booked_between`, `venues_of` and `free_venues`, for the people of the meetings; `venues_follow`, by which
//! `meetings` and `series` take a place along when a meeting moves; and `keep` and `keep_booked`, by which a record takes effect,
//! live and when the journal is read.
//!
//! A meeting has its place at the time it was booked for. When the meeting moves, `venues_follow` books the same place at the new
//! time if it is free then; otherwise the meeting has none, and its room is told.

use std::collections::{BTreeMap, BTreeSet};

use crewcraft_proto::series::MAX_OCCURRENCES;
use crewcraft_proto::venues::{MAX_VENUES, Venue, VenueAnswer, name_of};

use crate::durable::{DurableError, DurableServer};
use crate::meetings::{Meeting, MeetingError, Meetings};
use crate::new_room::People;
use crate::op::{MeetingOp, Op};
use crate::server::{Server, ServerError};

/// Why nothing was done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VenueError {
    /// There is no such place.
    NotFound,
    BadName,
    NameTaken,
    /// The server has as many as it can.
    Full,
    /// Only an administrator changes the list.
    NotAllowed,
    /// It is taken at the time of every meeting that was named.
    Taken,
    Meeting(MeetingError),
}

fn durable(error: DurableError) -> VenueError {
    VenueError::Meeting(MeetingError::Durable(error))
}

/// One place, as the journal has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub(crate) name: String,
    pub(crate) seats: u16,
}

/// What a meeting has: which place, and the start and length the meeting had when it was booked.
type Booking = (u32, u64, u16);

/// Every place, and what is booked.
#[derive(Debug, Clone, Default)]
pub(crate) struct Venues {
    /// The number of the last one that was added.
    last: u32,
    all: BTreeMap<u32, Kept>,
    booked: BTreeMap<u64, Booking>,
}

/// How a record says that meetings have a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Booked {
    /// Somebody booked it.
    Chosen,
    /// Somebody gave it back.
    GivenBack,
    /// It went along when the meetings moved.
    Followed,
    /// It is taken at the time the meetings have now.
    Lost,
}

impl Booked {
    const ALL: [Self; 4] = [Self::Chosen, Self::GivenBack, Self::Followed, Self::Lost];

    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Chosen => 1,
            Self::GivenBack => 2,
            Self::Followed => 3,
            Self::Lost => 4,
        }
    }

    pub(crate) fn from_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|how| how.code() == code)
    }
}

/// The place `venue` is `kept` from now on; `None`: it is gone, and no meeting has it any more.
pub(crate) fn keep(meetings: &mut Meetings, venue: u32, kept: Option<Kept>) {
    let venues = &mut meetings.venues;
    match kept {
        Some(kept) => {
            venues.last = venues.last.max(venue);
            venues.all.insert(venue, kept);
        }
        None => {
            venues.all.remove(&venue);
            venues.booked.retain(|_, (of, ..)| *of != venue);
        }
    }
}

/// `those` of `slug` have the place `venue` from now on, or no longer, and the room is told unless it only went along. `Err` means
/// that the journal does not match.
pub(crate) fn keep_booked(
    server: &mut Server,
    meetings: &mut Meetings,
    (slug, actor): (&str, &str),
    (venue, how): (u32, Booked),
    those: &[u64],
) -> Result<(), ()> {
    let mut title = None;
    for id in those {
        let record = meetings.meetings.get(id).filter(|record| record.room == slug).ok_or(())?;
        title.get_or_insert_with(|| record.title.clone());
        match how {
            Booked::Chosen | Booked::Followed => meetings.venues.booked.insert(*id, (venue, record.start_ms, record.duration)),
            Booked::GivenBack | Booked::Lost => meetings.venues.booked.remove(id),
        };
    }
    let title = title.ok_or(())?;
    let name = || meetings.venues.all.get(&venue).map(|kept| kept.name.as_str()).ok_or(());
    let many = those.len();
    let words = match how {
        Booked::Chosen if many == 1 => format!("booked {} for the meeting: {title}", name()?),
        Booked::Chosen => format!("booked {} for {many} meetings that repeat: {title}", name()?),
        Booked::GivenBack if many == 1 => format!("gave back the place of the meeting: {title}"),
        Booked::GivenBack => format!("gave back the place of {many} meetings that repeat: {title}"),
        Booked::Followed => return Ok(()),
        Booked::Lost if many == 1 => format!("moved a meeting to a time when {} is taken, so it has no place now: {title}", name()?),
        Booked::Lost => format!("moved {many} meetings to times when {} is taken, so they have no place now: {title}", name()?),
    };
    server.room_line(slug, actor, &words).map(|_| ()).map_err(|_| ())
}

/// When each place is taken: from, until. What is in one list does not overlap, so it is in the order of both.
struct Taken(BTreeMap<u32, Vec<(u64, u64)>>);

impl Taken {
    fn is_free(&self, venue: u32, record: &Meeting) -> bool {
        self.place(venue, record).is_ok()
    }

    /// Where in the list `record` would be; `Err` when the place is taken then.
    fn place(&self, venue: u32, record: &Meeting) -> Result<usize, ()> {
        let Some(taken) = self.0.get(&venue) else { return Ok(0) };
        let at = taken.partition_point(|(_, until)| *until <= record.start_ms);
        if taken.get(at).is_some_and(|(from, _)| *from < record.end_ms()) { Err(()) } else { Ok(at) }
    }

    /// `record` has it from now on, if it is free then.
    fn take(&mut self, venue: u32, record: &Meeting) -> bool {
        let Ok(at) = self.place(venue, record) else { return false };
        self.0.entry(venue).or_default().insert(at, (record.start_ms, record.end_ms()));
        true
    }
}

impl Meetings {
    /// The place that `record` has.
    pub(crate) fn venue_of(&self, record: &Meeting) -> Option<u32> {
        let (venue, start_ms, duration) = self.venues.booked.get(&record.id)?;
        (!record.cancelled && (*start_ms, *duration) == (record.start_ms, record.duration)).then_some(*venue)
    }

    /// The name of that.
    pub(crate) fn venue_name(&self, record: &Meeting) -> Option<&str> {
        Some(self.venues.all.get(&self.venue_of(record)?)?.name.as_str())
    }

    /// Every meeting that has a place, and which.
    fn with_venue(&self) -> impl Iterator<Item = (&Meeting, u32)> {
        let records = self.venues.booked.keys().filter_map(|id| self.meetings.get(id));
        records.filter_map(|record| Some((record, self.venue_of(record)?)))
    }

    /// When the places are taken by meetings other than `except`.
    fn taken(&self, except: &BTreeSet<u64>) -> Taken {
        let mut all = BTreeMap::<_, Vec<_>>::new();
        for (record, venue) in self.with_venue().filter(|(record, _)| !except.contains(&record.id)) {
            all.entry(venue).or_default().push((record.start_ms, record.end_ms()));
        }
        all.values_mut().for_each(|taken| taken.sort_unstable());
        Taken(all)
    }
}

impl DurableServer {
    /// Every place to meet, by name, and whether `user` may change them.
    pub fn venues(&self, user: &str, people: &dyn People, now_ms: u64) -> VenueAnswer {
        let mut booked = BTreeMap::<u32, u32>::new();
        for (record, venue) in self.meetings.with_venue() {
            *booked.entry(venue).or_default() += u32::from(record.end_ms() > now_ms);
        }
        let one = |(id, kept): (&u32, &Kept)| Venue {
            id: *id,
            name: kept.name.clone(),
            seats: kept.seats,
            booked: booked.get(id).copied().unwrap_or_default(),
        };
        let mut venues: Vec<Venue> = self.meetings.venues.all.iter().map(one).collect();
        venues.sort_by_cached_key(|venue| venue.name.to_lowercase());
        VenueAnswer::All { venues, may_change: people.administers(user) }
    }

    /// An administrator adds a place to meet.
    pub fn add_venue(&mut self, user: &str, people: &dyn People, name: &str, seats: u16, now_ms: u64) -> Result<u32, VenueError> {
        self.may_change_venues(user, people)?;
        let name = self.venue_called(name, None)?;
        if self.meetings.venues.all.len() >= MAX_VENUES {
            return Err(VenueError::Full);
        }
        let venue = self.meetings.venues.last.checked_add(1).ok_or(VenueError::Full)?;
        self.record_venue(user, venue, Some(Kept { name, seats }), now_ms)?;
        Ok(venue)
    }

    /// An administrator gives one another name or number of seats.
    pub fn change_venue(&mut self, user: &str, people: &dyn People, venue: u32, (name, seats): (&str, u16), now_ms: u64) -> Result<(), VenueError> {
        self.may_change_venues(user, people)?;
        let now = self.meetings.venues.all.get(&venue).ok_or(VenueError::NotFound)?;
        let kept = Kept { name: self.venue_called(name, Some(venue))?, seats };
        if kept == *now { Ok(()) } else { self.record_venue(user, venue, Some(kept), now_ms) }
    }

    /// An administrator takes one away. Meetings that had it have none then.
    pub fn remove_venue(&mut self, user: &str, people: &dyn People, venue: u32, now_ms: u64) -> Result<(), VenueError> {
        self.may_change_venues(user, people)?;
        self.meetings.venues.all.get(&venue).ok_or(VenueError::NotFound)?;
        self.record_venue(user, venue, None, now_ms)
    }

    fn may_change_venues(&self, user: &str, people: &dyn People) -> Result<(), VenueError> {
        self.check_alive().map_err(durable)?;
        if people.administers(user) { Ok(()) } else { Err(VenueError::NotAllowed) }
    }

    /// `text` as the name of `venue`, or of a new one, if no other has it.
    fn venue_called(&self, text: &str, venue: Option<u32>) -> Result<String, VenueError> {
        let name = name_of(text).ok_or(VenueError::BadName)?;
        let lower = name.to_lowercase();
        let taken = self.meetings.venues.all.iter().any(|(id, kept)| Some(*id) != venue && kept.name.to_lowercase() == lower);
        if taken { Err(VenueError::NameTaken) } else { Ok(name.to_owned()) }
    }

    fn record_venue(&mut self, user: &str, venue: u32, kept: Option<Kept>, now_ms: u64) -> Result<(), VenueError> {
        self.venue_token(user, now_ms)?;
        self.record(&Op::Venue { venue, actor: user.to_owned(), now_ms, kept: kept.clone() }).map_err(durable)?;
        keep(&mut self.meetings, venue, kept);
        Ok(())
    }

    fn venue_token(&mut self, user: &str, now_ms: u64) -> Result<(), VenueError> {
        if self.server.take_token(user, now_ms) { Ok(()) } else { Err(durable(DurableError::Server(ServerError::RateLimited))) }
    }

    /// `actor`, who may change `meetings`, all of one room, books `venue` for them, or gives back what they have. Those at whose
    /// time it is taken stay as they are; when that is all of them, it is `Taken`. Which of them have a place then.
    pub fn book_venue(&mut self, actor: &str, venue: Option<u32>, meetings: &[u64], now_ms: u64) -> Result<VenueAnswer, VenueError> {
        self.check_alive().map_err(durable)?;
        let asked: BTreeSet<u64> = meetings.iter().copied().collect();
        let slug = self.bookable(actor, meetings, now_ms)?;
        let all = &self.meetings;
        let those = asked.iter().filter_map(|id| all.meetings.get(id));
        let change: Vec<u64> = match venue {
            None => those.filter(|record| all.venue_of(record).is_some()).map(|record| record.id).collect(),
            Some(venue) => {
                all.venues.all.get(&venue).ok_or(VenueError::NotFound)?;
                // What those that have it already take is theirs, before anybody else's turn.
                let (have, want): (Vec<_>, Vec<_>) = those.partition(|record| all.venue_of(record) == Some(venue));
                let mut taken = all.taken(&want.iter().map(|record| record.id).collect());
                let change: Vec<u64> = want.into_iter().filter(|record| taken.take(venue, record)).map(|record| record.id).collect();
                if change.is_empty() && have.is_empty() {
                    return Err(VenueError::Taken);
                }
                change
            }
        };
        if !change.is_empty() {
            self.venue_token(actor, now_ms)?;
            let how = if venue.is_some() { Booked::Chosen } else { Booked::GivenBack };
            self.record_booked((&slug, actor), (venue.unwrap_or_default(), how), change, now_ms).map_err(VenueError::Meeting)?;
        }
        Ok(self.booked(asked))
    }

    /// The room of `meetings`, if `actor` may change each of them, and none is over.
    fn bookable(&self, actor: &str, meetings: &[u64], now_ms: u64) -> Result<String, VenueError> {
        let mut room = None;
        for id in meetings {
            let record = self.visible(actor, *id).ok_or(VenueError::Meeting(MeetingError::NoSuchMeeting))?;
            self.changeable_by(&record.room, actor, *id, record.version).map_err(VenueError::Meeting)?;
            if record.end_ms() <= now_ms {
                return Err(VenueError::Meeting(MeetingError::NotAllowed));
            }
            if *room.get_or_insert(&record.room) != &record.room {
                return Err(VenueError::Meeting(MeetingError::BadField));
            }
        }
        let some = (1..=MAX_OCCURRENCES).contains(&meetings.len());
        room.filter(|_| some).cloned().ok_or(VenueError::Meeting(MeetingError::BadField))
    }

    fn record_booked(
        &mut self,
        (slug, actor): (&str, &str),
        (venue, how): (u32, Booked),
        meetings: Vec<u64>,
        now_ms: u64,
    ) -> Result<(), MeetingError> {
        let Some(&meeting) = meetings.first() else { return Ok(()) };
        let op = MeetingOp::Venue { slug: slug.to_owned(), meeting, actor: actor.to_owned(), now_ms, venue, how, meetings: meetings.clone() };
        self.record(&Op::Meeting(op)).map_err(MeetingError::Durable)?;
        keep_booked(&mut self.server, &mut self.meetings, (slug, actor), (venue, how), &meetings).map_err(|()| MeetingError::NoSuchMeeting)
    }

    /// `actor` changed meetings of `slug`. Those of them that had a place at another time have it at the new one, if it is free, and
    /// so do `new` ones, which are to have `venue`.
    pub(crate) fn venues_follow(
        &mut self,
        (slug, actor): (&str, &str),
        changed: impl IntoIterator<Item = u64>,
        (venue, new): (Option<u32>, impl IntoIterator<Item = u64>),
        now_ms: u64,
    ) -> Result<(), MeetingError> {
        let mut wanted = BTreeMap::<u32, Vec<u64>>::new();
        for id in changed {
            let Some((had, ..)) = self.meetings.venues.booked.get(&id) else { continue };
            if self.meetings.meetings.get(&id).is_some_and(|record| !record.cancelled && self.meetings.venue_of(record).is_none()) {
                wanted.entry(*had).or_default().push(id);
            }
        }
        if let Some(venue) = venue {
            wanted.entry(venue).or_default().extend(new);
        }
        for (venue, those) in wanted {
            let mut taken = self.meetings.taken(&BTreeSet::new());
            let records = those.iter().filter_map(|id| self.meetings.meetings.get(id));
            let (have, lost): (Vec<_>, Vec<_>) = records.partition(|record| taken.take(venue, record));
            let (have, lost) = (have.iter().map(|one| one.id).collect(), lost.iter().map(|one| one.id).collect());
            self.record_booked((slug, actor), (venue, Booked::Followed), have, now_ms)?;
            self.record_booked((slug, actor), (venue, Booked::Lost), lost, now_ms)?;
        }
        Ok(())
    }

    /// Which place each meeting of `meetings_between` has.
    pub fn booked_between(&self, user: &str, from_ms: u64, to_ms: u64) -> Result<VenueAnswer, VenueError> {
        let page = self.meetings_between(user, from_ms, to_ms).map_err(VenueError::Meeting)?;
        Ok(self.booked(page.meetings.iter().map(|meeting| meeting.id)))
    }

    /// Which place each of `meetings`, which `user` can see, has.
    pub fn venues_of(&self, user: &str, meetings: &[u64]) -> Result<VenueAnswer, VenueError> {
        self.seen(user, meetings)?;
        Ok(self.booked(meetings.iter().copied()))
    }

    fn seen(&self, user: &str, meetings: &[u64]) -> Result<Vec<&Meeting>, VenueError> {
        let visible = |id: &u64| self.visible(user, *id).ok_or(VenueError::Meeting(MeetingError::NoSuchMeeting));
        meetings.iter().map(visible).collect()
    }

    fn booked(&self, meetings: impl IntoIterator<Item = u64>) -> VenueAnswer {
        let records = meetings.into_iter().filter_map(|id| self.meetings.meetings.get(&id));
        VenueAnswer::Booked(records.filter_map(|record| Some((record.id, self.meetings.venue_of(record)?))).collect())
    }

    /// For how many of `meetings`, which `user` can see, each place is free, or theirs.
    pub fn free_venues(&self, user: &str, meetings: &[u64]) -> Result<VenueAnswer, VenueError> {
        let records = self.seen(user, meetings)?;
        let taken = self.meetings.taken(&meetings.iter().copied().collect());
        let free = |venue: &u32| u16::try_from(records.iter().filter(|record| taken.is_free(*venue, record)).count()).unwrap_or(u16::MAX);
        Ok(VenueAnswer::Free(self.meetings.venues.all.keys().map(|venue| (*venue, free(venue))).collect()))
    }
}
