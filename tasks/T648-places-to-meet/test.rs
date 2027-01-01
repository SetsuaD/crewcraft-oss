//! T648: places to meet that the server lists, such as its meeting rooms: who changes the list, who books one, that a place has one
//! meeting at a time, that it goes along when the meeting moves, and that a restart keeps it all.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::later::Every;
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::request::{FEATURE_MEETINGS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::series::{About, Moved};
use crewcraft_proto::venues::{MAX_VENUES, Venue, VenueAnswer, VenueAsk, decode_venues};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_CONFLICT, E_NAME_TAKEN, E_NO_SUCH_FILE, E_NO_SUCH_MEETING, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::meetings::{Draft, MeetingError};
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::venues::VenueError;

const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
/// Owns both rooms, and is the server's administrator.
const ANA: &str = "ana@example.org";
/// Calls the meetings.
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
/// In the other room only.
const EVE: &str = "eve@example.org";

struct Staff;

impl People for Staff {
    fn includes(&self, _: &str) -> bool {
        true
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }

    fn administers(&self, email: &str) -> bool {
        email == ANA
    }
}

struct Office {
    path: PathBuf,
    server: Option<DurableServer>,
    room: String,
    yard: String,
    now: u64,
}

impl Office {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t648-{name}-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let (room, yard) = (server.create_room(ANA, "Project").unwrap(), server.create_room(ANA, "Yard").unwrap());
        for (room, person) in [(&room, BO), (&room, CY), (&yard, EVE)] {
            server.add_member(room, ANA, person, Role::Member).unwrap();
        }
        Self { path, server: Some(server), room, yard, now: T0 }
    }

    fn server(&mut self) -> &mut DurableServer {
        self.server.as_mut().unwrap()
    }

    /// A second later, so that nobody asks too much at once.
    fn later(&mut self) -> u64 {
        self.now += 1000;
        self.now
    }

    fn add(&mut self, name: &str) -> u32 {
        let now = self.later();
        self.server().add_venue(ANA, &Staff, name, 8, now).unwrap()
    }

    fn meet(&mut self, who: &str, start_ms: u64) -> u64 {
        let room = if who == EVE { self.yard.clone() } else { self.room.clone() };
        self.server().schedule_meeting(&room, who, &draft(start_ms), T0).unwrap()
    }

    fn book(&mut self, who: &str, venue: Option<u32>, meetings: &[u64]) -> Result<Vec<(u64, u32)>, VenueError> {
        let now = self.later();
        self.server().book_venue(who, venue, meetings, now).map(booked)
    }

    /// Of the meetings `who` sees in the first days, those that have a place.
    fn booked(&mut self, who: &str) -> Vec<(u64, u32)> {
        booked(self.server().booked_between(who, T0, T0 + 7 * DAY).unwrap())
    }

    fn free(&mut self, who: &str, meetings: &[u64]) -> Vec<(u32, u16)> {
        let VenueAnswer::Free(free) = self.server().free_venues(who, meetings).unwrap() else { panic!() };
        free
    }

    fn places(&mut self) -> Vec<(String, u32)> {
        self.places_at(T0)
    }

    /// Each place, and how many meetings that are not over at `now` have it.
    fn places_at(&mut self, now: u64) -> Vec<(String, u32)> {
        let VenueAnswer::All { venues, .. } = self.server().venues(CY, &Staff, now) else { panic!() };
        venues.into_iter().map(|venue| (venue.name, venue.booked)).collect()
    }

    fn head(&mut self) -> u64 {
        let room = self.room.clone();
        self.server().server().room(&room).unwrap().head()
    }

    /// What the last line of the room says.
    fn line(&mut self) -> String {
        let (room, head) = (self.room.clone(), self.head());
        let Since::Events(events) = self.server().server().room(&room).unwrap().sync(CY, head - 1).unwrap() else { panic!() };
        events.last().unwrap().1.html.clone()
    }

    fn move_to(&mut self, meeting: u64, start_ms: u64) {
        let (room, version) = (self.room.clone(), self.server().meeting(meeting).unwrap().version);
        self.server().edit_meeting(&room, BO, meeting, version, &draft(start_ms), T0).unwrap();
    }

    fn restart(&mut self) {
        self.server = None;
        self.server = Some(DurableServer::open(&self.path).unwrap());
    }
}

impl Drop for Office {
    fn drop(&mut self) {
        self.server = None;
        let _ = fs::remove_file(&self.path);
    }
}

fn draft(start_ms: u64) -> Draft<'static> {
    Draft { title: "Round", start_ms, duration: 60, agenda: "" }
}

fn booked(answer: VenueAnswer) -> Vec<(u64, u32)> {
    let VenueAnswer::Booked(booked) = answer else { panic!("{answer:?}") };
    booked
}

#[test]
fn an_administrator_changes_the_list_and_everybody_reads_it() {
    let mut o = Office::new("list");
    let south = o.add("south room");
    let north = o.add("  North room ");
    assert_eq!(o.places(), [("North room".to_owned(), 0), ("south room".to_owned(), 0)]);
    let now = o.later();
    for bad in ["", "  ", "a\nb"] {
        assert_eq!(o.server().add_venue(ANA, &Staff, bad, 8, now), Err(VenueError::BadName), "{bad:?}");
    }
    assert_eq!(o.server().add_venue(ANA, &Staff, "NORTH ROOM", 8, now), Err(VenueError::NameTaken));
    assert_eq!(o.server().change_venue(ANA, &Staff, south, ("North room", 8), now), Err(VenueError::NameTaken));
    assert_eq!(o.server().change_venue(ANA, &Staff, 9, ("Attic", 8), now), Err(VenueError::NotFound));
    o.server().change_venue(ANA, &Staff, north, ("North Room", 12), now).unwrap();
    assert_eq!(o.server().add_venue(BO, &Staff, "Attic", 8, now), Err(VenueError::NotAllowed));
    assert_eq!(o.server().change_venue(BO, &Staff, south, ("Attic", 8), now), Err(VenueError::NotAllowed));
    assert_eq!(o.server().remove_venue(BO, &Staff, south, now), Err(VenueError::NotAllowed));

    o.server().remove_venue(ANA, &Staff, south, now).unwrap();
    assert_eq!(o.server().remove_venue(ANA, &Staff, south, now), Err(VenueError::NotFound));
    o.restart();
    let all = |may_change| VenueAnswer::All { venues: vec![Venue { id: north, name: "North Room".into(), seats: 12, booked: 0 }], may_change };
    assert_eq!(o.server().venues(BO, &Staff, T0), all(false));
    assert_eq!(o.server().venues(ANA, &Staff, T0), all(true));
    for n in 1..MAX_VENUES {
        assert!(o.add(&format!("Room {n}")) > north, "a number is used once");
    }
    let now = o.later();
    assert_eq!(o.server().add_venue(ANA, &Staff, "One more", 8, now), Err(VenueError::Full));
}

#[test]
fn a_place_has_one_meeting_at_a_time() {
    let mut o = Office::new("one");
    let (north, south) = (o.add("North room"), o.add("South room"));
    let (early, late) = (o.meet(BO, T0 + DAY), o.meet(BO, T0 + DAY + HOUR));
    let theirs = o.meet(EVE, T0 + DAY + 30 * MINUTE);

    assert_eq!(o.book(BO, Some(north), &[early]), Ok(vec![(early, north)]));
    assert!(o.line().ends_with("booked North room for the meeting: Round"), "{}", o.line());
    assert_eq!(o.free(EVE, &[theirs]), [(north, 0), (south, 1)]);
    assert_eq!(o.book(EVE, Some(north), &[theirs]), Err(VenueError::Taken), "half of it");
    // One begins when the other ends.
    assert_eq!(o.free(BO, &[early, late]), [(north, 2), (south, 2)], "theirs is free for them");
    assert_eq!(o.book(BO, Some(north), &[late]), Ok(vec![(late, north)]));
    assert_eq!(o.places()[0], ("North room".to_owned(), 2));
    assert_eq!(o.places_at(T0 + DAY + HOUR)[0], ("North room".to_owned(), 1), "the first is over");

    let head = o.head();
    assert_eq!(o.book(BO, Some(north), &[early]), Ok(vec![(early, north)]), "the same again");
    assert_eq!(o.head(), head, "nobody is told of what does not change");
    assert_eq!(o.book(EVE, Some(south), &[theirs]), Ok(vec![(theirs, south)]));
    assert_eq!(o.booked(CY), [(early, north), (late, north)], "a week has the places of the meetings they see");
    o.restart();
    assert_eq!((o.booked(CY), o.booked(EVE)), (vec![(early, north), (late, north)], vec![(theirs, south)]));

    // Given back, cancelled, or the place is gone: others can have it.
    assert_eq!(o.book(BO, None, &[early]), Ok(vec![]));
    assert!(o.line().ends_with("gave back the place of the meeting: Round"), "{}", o.line());
    let room = o.room.clone();
    o.server().cancel_meeting(&room, BO, late, 1, T0).unwrap();
    assert_eq!(o.places()[0], ("North room".to_owned(), 0));
    assert_eq!(o.book(EVE, Some(north), &[theirs]), Ok(vec![(theirs, north)]), "another place instead");
    assert_eq!(o.places(), [("North room".to_owned(), 1), ("South room".to_owned(), 0)]);
    let now = o.later();
    o.server().remove_venue(ANA, &Staff, north, now).unwrap();
    assert_eq!(o.booked(EVE), []);
    o.restart();
    assert_eq!((o.booked(EVE), o.booked(CY)), (vec![], vec![]));
}

#[test]
fn whoever_may_change_a_meeting_books_for_it() {
    let mut o = Office::new("who");
    let north = o.add("North room");
    let (meeting, other) = (o.meet(BO, T0 + DAY), o.meet(EVE, T0 + DAY));
    let refused = |error| Err(VenueError::Meeting(error));
    assert_eq!(o.book(CY, Some(north), &[meeting]), refused(MeetingError::NotAllowed));
    assert_eq!(o.book(EVE, Some(north), &[meeting]), refused(MeetingError::NoSuchMeeting), "as if there were none");
    assert_eq!(o.server().free_venues(EVE, &[meeting]).map(booked), refused(MeetingError::NoSuchMeeting));
    assert_eq!(o.book(BO, Some(9), &[meeting]), Err(VenueError::NotFound));
    assert_eq!(o.book(BO, Some(north), &[]), refused(MeetingError::BadField));
    assert_eq!(o.book(ANA, Some(north), &[meeting, other]), refused(MeetingError::BadField), "of two rooms");
    o.book(ANA, Some(north), &[meeting]).unwrap();
    let now = o.now;
    o.now = T0 + DAY + HOUR;
    assert_eq!(o.book(BO, None, &[meeting]), refused(MeetingError::NotAllowed), "it is over");
    o.now = now;
    let begun = o.meet(BO, T0 + 2 * DAY);
    o.server().join_meeting(BO, begun, T0).unwrap();
    assert_eq!(o.book(BO, Some(north), &[begun]), refused(MeetingError::NotAllowed));
}

#[test]
fn a_place_goes_along_with_a_meeting_when_it_is_free_then() {
    let mut o = Office::new("along");
    let north = o.add("North room");
    let (meeting, other) = (o.meet(BO, T0 + DAY), o.meet(EVE, T0 + 2 * DAY));
    o.book(BO, Some(north), &[meeting]).unwrap();
    o.book(EVE, Some(north), &[other]).unwrap();

    let head = o.head();
    o.move_to(meeting, T0 + DAY + 30 * MINUTE);
    assert_eq!(o.booked(CY), [(meeting, north)]);
    assert_eq!(o.head(), head + 1, "the line says that it moved, and no more");
    o.move_to(meeting, T0 + 2 * DAY - 30 * MINUTE);
    assert_eq!(o.booked(CY), []);
    assert!(o.line().ends_with("moved a meeting to a time when North room is taken, so it has no place now: Round"), "{}", o.line());
    o.move_to(meeting, T0 + 3 * DAY);
    assert_eq!(o.booked(CY), [], "it has none until somebody books one");
    o.restart();
    assert_eq!((o.booked(CY), o.booked(EVE)), (vec![], vec![(other, north)]));
}

#[test]
fn meetings_that_repeat_have_a_place_where_it_is_free() {
    let mut o = Office::new("repeat");
    let north = o.add("North room");
    let taken = o.meet(EVE, T0 + 2 * DAY);
    o.book(EVE, Some(north), &[taken]).unwrap();
    let about = About { title: "Stand-up".into(), duration: 60, agenda: String::new() };
    let room = o.room.clone();
    let starts = [1, 2, 3].map(|day| T0 + day * DAY);
    o.server().schedule_series(&room, BO, (Every::Day, &about), &starts, T0).unwrap();
    let (first, second, third) = (taken + 1, taken + 2, taken + 3);
    assert_eq!(o.free(BO, &[first, second, third]), [(north, 2)]);
    assert_eq!(o.book(BO, Some(north), &[first, second, third]), Ok(vec![(first, north), (third, north)]));
    assert!(o.line().ends_with("booked North room for 2 meetings that repeat: Stand-up"), "{}", o.line());
    assert_eq!(o.book(BO, Some(north), &[second, third]), Ok(vec![(third, north)]), "theirs already");

    // All an hour and a half earlier: the second could have it, but never had it.
    let moved = |meeting, day: u64| Moved { meeting, version: 1, start_ms: T0 + day * DAY - 90 * MINUTE };
    o.server().change_series(BO, &about, &[moved(first, 1), moved(second, 2), moved(third, 3)], T0).unwrap();
    assert_eq!(o.booked(CY), [(first, north), (third, north)]);

    // From the first on also on two days more, of which one is taken: new ones are where the first one is.
    let busy = o.meet(EVE, T0 + 5 * DAY);
    o.book(EVE, Some(north), &[busy]).unwrap();
    let stay = Moved { meeting: first, version: 2, start_ms: T0 + DAY };
    let new = [T0 + 4 * DAY, T0 + 5 * DAY];
    o.server().plan_series(BO, (Every::Week, &about), &[stay], &[(second, 2), (third, 2)], &new, T0).unwrap();
    assert_eq!(o.booked(CY), [(first, north), (busy + 1, north)]);
    o.restart();
    assert_eq!(o.booked(CY), [(first, north), (busy + 1, north)]);
}

#[test]
fn an_app_that_was_told_of_it_books_over_the_wire() {
    let mut o = Office::new("wire");
    let (meeting, other) = (o.meet(BO, T0 + DAY), o.meet(EVE, T0 + DAY));
    let server = o.server.as_mut().unwrap();
    let mut told = |who: &str, more: u64, ask: VenueAsk| {
        let mut connection = Connection::with_features(who, FEATURE_MEETINGS | FEATURE_MORE);
        let mut asked =
            |request: &Request| connection.receive_durable_with(server, &Staff, &encode(&encode_request(1, request).unwrap()).unwrap(), T0).unwrap();
        asked(&Request::MoreFeatures { features: more });
        let mut decoder = Decoder::new();
        decoder.push(&asked(&Request::Venues(ask)));
        match decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1 {
            Response::Error { code, .. } => Err(code),
            Response::Ok { .. } => Ok(decode_venues(&decoder.next_frame().unwrap().unwrap()).unwrap().1),
        }
    };
    let add = || VenueAsk::Add { name: "North room".into(), seats: 8 };
    assert_eq!(told(ANA, 0, add()), Err(E_NOT_ALLOWED), "an app that did not ask for them");
    assert_eq!(told(BO, more::VENUES, add()), Err(E_NOT_ALLOWED));
    let Ok(VenueAnswer::All { venues, may_change: true }) = told(ANA, more::VENUES, add()) else { panic!() };
    let north = venues[0].id;
    assert_eq!(told(ANA, more::VENUES, add()), Err(E_NAME_TAKEN));
    let change = VenueAsk::Change { venue: north, name: "North".into(), seats: 0 };
    let all = |booked, may_change| Ok(VenueAnswer::All { venues: vec![Venue { id: north, name: "North".into(), seats: 0, booked }], may_change });
    assert_eq!(told(ANA, more::VENUES, change), all(0, true));
    let book = |venue, meeting| VenueAsk::Book { venue: Some(venue), meetings: vec![meeting] };
    assert_eq!(told(BO, more::VENUES, book(north + 1, meeting)), Err(E_NO_SUCH_FILE));
    assert_eq!(told(BO, more::VENUES, book(north, meeting)), Ok(VenueAnswer::Booked(vec![(meeting, north)])));
    assert_eq!(told(EVE, more::VENUES, book(north, other)), Err(E_CONFLICT));
    assert_eq!(told(EVE, more::VENUES, VenueAsk::Free { meetings: vec![other] }), Ok(VenueAnswer::Free(vec![(north, 0)])));
    let between = VenueAsk::Between { from_ms: T0, to_ms: T0 + 2 * DAY };
    assert_eq!(told(CY, more::VENUES, between), Ok(VenueAnswer::Booked(vec![(meeting, north)])));
    let of = VenueAsk::Of { meetings: vec![meeting] };
    assert_eq!(told(CY, more::VENUES, of.clone()), Ok(VenueAnswer::Booked(vec![(meeting, north)])));
    assert_eq!(told(EVE, more::VENUES, of), Err(E_NO_SUCH_MEETING));
    assert_eq!(told(CY, more::VENUES, VenueAsk::List), all(1, false));
    assert_eq!(told(ANA, more::VENUES, VenueAsk::Remove { venue: north }), Ok(VenueAnswer::All { venues: vec![], may_change: true }));
}
