//! Places to meet in the command-line chat (task T648): `meeting places …` and `meeting place …`.
//!
//! Owns: reading what comes after those words, how places are shown, and why the server refused. Called by: `meeting_commands`, and
//! `worker` for the refusals and the names. Calls: the session's `Venues` request.

use std::collections::BTreeMap;

use crewcraft_desktop_ui::venues::{meetings_words, read_seats, seats_words};
use crewcraft_proto::venues::{Venue, VenueAnswer, VenueAsk};

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::room_commands::printable;
use crate::signed_in::SignedInSession;
use crate::worker::meeting_refusal;

const USE: &str = "Use meeting places, or after it add <name> [| <seats>], change <number> <name> [| <seats>], or remove <number>.";
pub(crate) const NO_VENUES: &str = "This server has no places to meet.";

/// Why the server refused `ask`.
pub(crate) fn refusal(ask: &VenueAsk, code: u16) -> &'static str {
    let booking = matches!(ask, VenueAsk::Book { .. });
    match code {
        3 if booking => "You cannot book a place for this meeting: you may not change it, it has begun or is cancelled, or it is over.",
        3 => "Only an administrator of the server changes the places to meet.",
        9 => "That place is not there any more.",
        13 => "That place is taken at that time.",
        21 => "Give the place a name of up to 64 letters, on one line.",
        32 => "Another place has that name.",
        34 => "The server has as many places as it can.",
        other => meeting_refusal(other),
    }
}

fn ask(session: &mut SignedInSession, ask: VenueAsk) -> Result<VenueAnswer, String> {
    session.venues(ask.clone()).map_err(|error| match error {
        LabError::Chat(ChatError::Unsupported) => NO_VENUES.to_owned(),
        LabError::Chat(ChatError::Rejected(code)) => refusal(&ask, code).to_owned(),
        // Such a name is not even sent.
        LabError::Chat(ChatError::Request(_)) => refusal(&ask, 21).to_owned(),
        error => format!("That failed ({error:?})."),
    })
}

/// The names of the places that `meetings` have; none on a server that has no places.
pub(crate) fn names_of(session: &mut SignedInSession, meetings: Vec<u64>) -> Result<BTreeMap<u64, String>, LabError> {
    if meetings.is_empty() || !session.venues_offered() {
        return Ok(BTreeMap::new());
    }
    let (VenueAnswer::All { venues, .. }, VenueAnswer::Booked(booked)) =
        (session.venues(VenueAsk::List)?, session.venues(VenueAsk::Of { meetings })?)
    else {
        return Ok(BTreeMap::new());
    };
    let name = |venue| venues.iter().find(|one| one.id == venue).map(|one| one.name.clone());
    Ok(booked.into_iter().filter_map(|(meeting, venue)| Some((meeting, name(venue)?))).collect())
}

fn all(answer: VenueAnswer) -> Vec<Venue> {
    if let VenueAnswer::All { venues, .. } = answer { venues } else { Vec::new() }
}

/// `meeting places`, and what an administrator does to them.
pub(crate) fn places(session: &mut SignedInSession, rest: &str) -> Result<String, String> {
    let (what, rest) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
    let number = |text: &str| text.parse::<u32>().ok().filter(|venue| *venue != 0).ok_or(USE);
    let fields = |rest: &str| {
        let (name, seats) = rest.split_once('|').unwrap_or((rest, ""));
        let name = Some(name.trim().to_owned()).filter(|name| !name.is_empty());
        name.zip(read_seats(seats)).ok_or(USE)
    };
    let answer = match what {
        "" => ask(session, VenueAsk::List)?,
        "add" => {
            let (name, seats) = fields(rest)?;
            ask(session, VenueAsk::Add { name, seats })?
        }
        "change" => {
            let (venue, rest) = rest.trim_start().split_once(' ').ok_or(USE)?;
            let (venue, (name, seats)) = (number(venue)?, fields(rest)?);
            ask(session, VenueAsk::Change { venue, name, seats })?
        }
        "remove" => ask(session, VenueAsk::Remove { venue: number(rest.trim())? })?,
        _ => return Err(USE.into()),
    };
    let line = |one: &Venue| format!("{} {}{}, {}", one.id, printable(&one.name), seats_words(one.seats), meetings_words(one.booked));
    let lines: Vec<_> = all(answer).iter().map(line).collect();
    Ok(if lines.is_empty() { "There are no places to meet yet.".to_owned() } else { lines.join("\n") })
}

/// `meeting place <number>.<version> [<place>|none]` for `meetings`, which that names: which places are free, or book one.
pub(crate) fn place(session: &mut SignedInSession, meetings: Vec<u64>, which: &str) -> Result<String, String> {
    let many = meetings.len();
    let venues = all(ask(session, VenueAsk::List)?);
    let which = which.trim();
    if which.is_empty() {
        let VenueAnswer::Free(free) = ask(session, VenueAsk::Free { meetings })? else { return Ok(String::new()) };
        let line = |one: &Venue| {
            let free = free.iter().find(|(venue, _)| *venue == one.id).map_or(0, |(_, free)| usize::from(*free));
            let says = match free {
                0 => "taken".to_owned(),
                _ if free == many => "free".to_owned(),
                _ => format!("free for {free} of {many}"),
            };
            format!("{} {}{}: {says}", one.id, printable(&one.name), seats_words(one.seats))
        };
        let lines: Vec<_> = venues.iter().map(line).collect();
        return Ok(if lines.is_empty() { "There are no places to meet yet.".to_owned() } else { lines.join("\n") });
    }
    let venue = match which {
        "none" => None,
        number => Some(number.parse::<u32>().ok().filter(|venue| *venue != 0).ok_or("Name the place by its number in meeting places, or none.")?),
    };
    let VenueAnswer::Booked(booked) = ask(session, VenueAsk::Book { venue, meetings })? else { return Ok(String::new()) };
    let Some(venue) = venue else {
        return Ok(if many == 1 { "The meeting has no place.".into() } else { format!("The {many} meetings have no place.") });
    };
    let name = venues.iter().find(|one| one.id == venue).map(|one| printable(&one.name)).unwrap_or_default();
    let have = booked.iter().filter(|(_, has)| *has == venue).count();
    Ok(if many == 1 { format!("The meeting is in {name}.") } else { format!("{have} of {many} meetings are in {name}.") })
}
