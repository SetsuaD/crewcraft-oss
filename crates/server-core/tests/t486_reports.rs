//! T486: a message is reported with what it said then; a moderator, who need not be in the room, closes the report or deletes
//! the message, which the audit log hears of; all of it is there after a restart; and nobody else reads any of it.
#![allow(clippy::unwrap_used)]

use std::fs;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::reports::{Handle, MAX_LISTED_REPORTS, Report, decode_reports};
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::{DurableServer, Moderation};
use crewcraft_server_core::new_room::{Nobody, People};
use crewcraft_server_core::reports::MAX_OPEN_REPORTS;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

/// A room of Ana, Bo and Cy, and one of Ana and Bo.
fn start(name: &str) -> (std::path::PathBuf, DurableServer, String, String) {
    let path = std::env::temp_dir().join(format!("t486-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let all = server.create_room(ANA, "All").unwrap();
    server.add_member(&all, ANA, BO, Role::Member).unwrap();
    server.add_member(&all, ANA, CY, Role::Member).unwrap();
    let two = server.create_room(ANA, "Two").unwrap();
    server.add_member(&two, ANA, BO, Role::Member).unwrap();
    (path, server, all, two)
}

/// The open reports.
fn open(server: &mut DurableServer) -> Vec<Report> {
    server.handle_reports(CY, None).unwrap().listed
}

#[test]
fn a_report_says_what_the_message_said_then() {
    let (path, mut server, all, two) = start("said");
    let first = server.post(&two, ANA, "**One** <b>", T0).unwrap();
    server.report(&two, BO, first, " Not nice. ", T0 + 5).unwrap();
    server.edit(&two, ANA, first, "Nothing", T0).unwrap();
    server.report(&two, BO, first, "Again", T0).unwrap();
    let own = server.post(&all, ANA, "Mine", T0).unwrap();
    assert!(server.report(&all, ANA, own, "", T0).is_err(), "one's own");
    assert!(server.report(&two, CY, first, "", T0).is_err(), "Cy is not in that room");
    let direct = server.open_direct(BO, ANA, &Everybody, T0).unwrap();
    let there = server.post(&direct, ANA, "Between us", T0).unwrap();
    server.report(&direct, BO, there, "", T0).unwrap();

    let expect = |server: &mut DurableServer, deletable: bool| {
        let listed = open(server);
        assert_eq!(listed.len(), 2, "{listed:?}");
        let Report { room, author, reporter, reported_ms, text, reason, .. } = &listed[0];
        let read = [room, author, reporter, text, reason].map(String::as_str);
        assert_eq!((read, *reported_ms), (["Two", ANA, BO, "One <b>", "Not nice."], T0 + 5));
        assert_eq!((listed[0].deletable, listed[1].room.as_str(), listed[1].text.as_str()), (deletable, "", "Between us"));
    };
    expect(&mut server, true);
    server.delete(&two, ANA, first).unwrap();
    expect(&mut server, false);
    drop(server);
    expect(&mut DurableServer::open(&path).unwrap(), false);
    fs::remove_file(path).unwrap();
}

#[test]
fn a_moderator_closes_a_report_or_deletes_the_message() {
    let (path, mut server, all, two) = start("handle");
    let [kept, gone, other] = ["kept words", "gone words", "other words"].map(|text| server.post(&two, ANA, text, T0).unwrap());
    server.add_member(&two, ANA, "di@example.org", Role::Member).unwrap();
    [kept, gone, other].into_iter().for_each(|target| server.report(&two, BO, target, "", T0).unwrap());
    server.report(&two, "di@example.org", gone, "I think so too", T0).unwrap();
    let numbers: Vec<u64> = open(&mut server).iter().map(|report| report.number).collect();

    let left = server.handle_reports(CY, Some((Handle::Close, numbers[0]))).unwrap();
    assert_eq!((left.open, left.listed.len()), (3, 3));
    let head = server.server().room(&two).unwrap().head();
    let left = server.handle_reports(CY, Some((Handle::Delete, numbers[1]))).unwrap();
    assert_eq!(left.listed.iter().map(|report| report.number).collect::<Vec<_>>(), [numbers[2]], "both reports of it are done with");
    let did: Vec<_> = server.take_moderated().into_iter().map(|did| (did.what, did.room, did.target, did.author)).collect();
    let of = |what, target| (what, two.clone(), target, ANA.to_owned());
    assert_eq!(did, [of(Moderation::ClosedReport, kept), of(Moderation::Deleted, gone)]);
    // Another moderator was faster.
    server.handle_reports(CY, Some((Handle::Delete, numbers[0]))).unwrap();
    assert!(server.take_moderated().is_empty());

    let check = |server: &mut DurableServer| {
        let room = server.server().room(&two).unwrap();
        assert_eq!(room.head(), head + 1, "everybody in the room hears of it");
        let mut found: Vec<u64> = server.search(BO, "words", 10).into_iter().map(|hit| hit.cursor).collect();
        found.sort_unstable();
        assert_eq!(found, [kept, other]);
        assert!(server.report(&two, BO, gone, "", T0).is_err());
        assert_eq!(open(server).len(), 1);
    };
    check(&mut server);
    // The number of a closed report is not used again.
    drop(server);
    let mut server = DurableServer::open(&path).unwrap();
    check(&mut server);
    let next = server.post(&all, ANA, "Next", T0).unwrap();
    server.report(&all, BO, next, "", T0).unwrap();
    assert!(open(&mut server)[1].number > numbers[3]);
    drop(server);
    fs::remove_file(path).unwrap();
}

#[test]
fn nobody_fills_the_list() {
    let (path, mut server, all, _) = start("many");
    let mut now = T0;
    for number in 0..=MAX_OPEN_REPORTS {
        now += 60_000;
        let target = server.post(&all, ANA, &format!("Message {number}"), now).unwrap();
        assert_eq!(server.report(&all, BO, target, "", now).is_ok(), number < MAX_OPEN_REPORTS, "{number}");
    }
    let target = server.post(&all, ANA, "One more", now).unwrap();
    server.report(&all, CY, target, "", now).unwrap();
    let reports = server.handle_reports(CY, None).unwrap();
    assert_eq!((reports.open as usize, reports.listed.len()), (MAX_OPEN_REPORTS + 1, MAX_LISTED_REPORTS));
    drop(server);
    fs::remove_file(path).unwrap();
}

/// Everybody has an account, and Cy is the one moderator.
struct Everybody;

impl People for Everybody {
    fn includes(&self, _: &str) -> bool {
        true
    }
    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
    fn moderates(&self, email: &str) -> bool {
        email == CY
    }
    fn anyone_moderates(&self) -> bool {
        true
    }
}

/// The answers to `requests` on this connection.
fn answers(people: &dyn People, connection: &mut Connection, server: &mut DurableServer, requests: &[Request]) -> Vec<Vec<u8>> {
    let bytes: Vec<u8> = requests.iter().flat_map(|request| encode(&encode_request(9, request).unwrap()).unwrap()).collect();
    let mut decoder = Decoder::new();
    decoder.push(&connection.receive_durable_with(server, people, &bytes, T0).unwrap());
    std::iter::from_fn(|| decoder.next_frame().unwrap()).collect()
}

#[test]
fn only_a_moderator_reads_them() {
    let (path, mut server, all, _) = start("agreed");
    let target = server.post(&all, ANA, "One", T0).unwrap();
    let agree = Request::MoreFeatures { features: more::REPORTS };
    let (report, read) = (Request::Report { room: all, target, reason: "Why".into() }, Request::Reports { handle: None });
    let [mut bo, mut cy, mut old] = [BO, CY, CY].map(|user| Connection::with_features(user, FEATURE_MORE));
    let ok = |answer: &[u8]| matches!(decode_response(answer).unwrap(), (9, Response::Ok { .. }));

    let told = answers(&Everybody, &mut bo, &mut server, &[agree.clone(), report.clone(), read.clone()]);
    assert!(told.len() == 3 && ok(&told[1]) && !ok(&told[2]), "{told:?}");
    let told = answers(&Everybody, &mut old, &mut server, &[report.clone(), read.clone()]);
    assert!(told.len() == 2 && !ok(&told[0]) && !ok(&told[1]), "it did not agree to these requests");
    let told = answers(&Everybody, &mut cy, &mut server, &[agree, read]);
    assert!(ok(&told[1]));
    let (id, reports) = decode_reports(&told[2]).unwrap();
    assert_eq!((id, reports.open, reports.listed[0].reason.as_str()), (9, 1, "Why"));
    // Without moderators nobody would read it.
    let told = answers(&Nobody, &mut cy, &mut server, &[report]);
    assert!(told.len() == 1 && !ok(&told[0]));
    drop(server);
    fs::remove_file(path).unwrap();
}
