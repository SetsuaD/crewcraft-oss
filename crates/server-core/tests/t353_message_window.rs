//! T353: windows of current messages between two cursors (docs/GAP-REPLAY.md "Older windows"). The server answers from
//! its current messages, so a window holds what the room says now, and says exactly whether its range holds more on
//! either side.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::current::{CurrentPage, CurrentRecord, MAX_CURRENT_MESSAGES, decode_page};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::request::{FEATURE_GAP_REPLAY, FEATURE_OLDER_MESSAGES, Request, Response, WindowFrom, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::current::CurrentError;
use crewcraft_server_core::dispatch::{E_NO_SUCH_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;

const ANA: &str = "ana@example.org";
const STRANGER: &str = "stranger@example.org";

struct Fixture {
    path: PathBuf,
    server: DurableServer,
    room: String,
    messages: Vec<u64>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn room_of(count: u64, name: &str) -> Fixture {
    let path = std::env::temp_dir().join(format!("crewcraft-t353-{name}-{}.journal", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let room = server.create_room(ANA, "Plans").unwrap();
    let messages = (0..count).map(|n| server.post(&room, ANA, &format!("plan {n}"), n * 10_000).unwrap()).collect();
    Fixture { path, server, room, messages }
}

impl Fixture {
    /// The window's message cursors, and whether its range holds older and newer ones.
    fn window(&self, after: u64, before: u64, from: WindowFrom) -> (Vec<u64>, bool, bool) {
        let (newer, frames) = self.server.window(&self.room, ANA, 7, after, before, from).unwrap();
        let pages = pages(&frames);
        let cursors = pages.iter().flat_map(|page| &page.records).map(|record| record.key().0).collect();
        (cursors, pages[0].older, newer)
    }
}

fn pages(frames: &[u8]) -> Vec<CurrentPage> {
    let mut decoder = Decoder::new();
    decoder.push(frames);
    let mut pages = Vec::new();
    while let Some(frame) = decoder.next_frame().unwrap() {
        pages.push(decode_page(&frame).unwrap().1);
    }
    pages
}

#[test]
fn a_window_takes_the_end_it_was_asked_for_and_says_what_is_left() {
    let fixture = room_of(120, "ends");
    let all = &fixture.messages;
    let end = all[119] + 1;
    let size = MAX_CURRENT_MESSAGES;

    assert_eq!(fixture.window(0, end, WindowFrom::Newest), (all[120 - size..].to_vec(), true, false));
    assert_eq!(fixture.window(0, end, WindowFrom::Oldest), (all[..size].to_vec(), false, true));
    // The range's own ends are not part of it, and a range that fits says that nothing is left.
    assert_eq!(fixture.window(all[10], all[20], WindowFrom::Newest), (all[11..20].to_vec(), false, false));
    assert_eq!(fixture.window(all[10], all[20], WindowFrom::Oldest), (all[11..20].to_vec(), false, false));
    // A range with nothing in it, or that ends before it starts, is an empty window and not an error.
    for (after, before) in [(all[10], all[11]), (all[10], all[10]), (all[20], all[10]), (u64::MAX, u64::MAX), (u64::MAX, 0)] {
        for from in [WindowFrom::Newest, WindowFrom::Oldest, WindowFrom::Around(all[10])] {
            assert_eq!(fixture.window(after, before, from), (Vec::new(), false, false));
        }
    }
}

#[test]
fn a_window_around_a_message_has_both_sides_and_one_that_is_gone_counts_as_not_given() {
    let mut fixture = room_of(120, "around");
    let all = fixture.messages.clone();
    let end = all[119] + 1;

    let (cursors, older, newer) = fixture.window(0, end, WindowFrom::Around(all[60]));
    let at = cursors.iter().position(|cursor| *cursor == all[60]).unwrap();
    assert!(at > 0 && at + 1 < cursors.len() && cursors.len() <= MAX_CURRENT_MESSAGES);
    assert_eq!(cursors, all[60 - at..60 - at + cursors.len()], "the window has no holes of its own");
    assert!(older && newer);
    // Near an end it has what there is.
    let (cursors, older, newer) = fixture.window(0, end, WindowFrom::Around(all[1]));
    assert_eq!(cursors[..2], all[..2]);
    assert!(!older && newer);
    let (cursors, older, newer) = fixture.window(0, end, WindowFrom::Around(all[119]));
    assert_eq!(cursors.last(), Some(&all[119]));
    assert!(older && !newer);

    fixture.server.delete(&fixture.room.clone(), ANA, all[60]).unwrap();
    let newest = fixture.window(0, end, WindowFrom::Newest);
    assert_eq!(fixture.window(0, end, WindowFrom::Around(all[60])), newest);
    // A message outside the range is not reached through it.
    assert_eq!(fixture.window(all[80], end, WindowFrom::Around(all[5])).0, fixture.window(all[80], end, WindowFrom::Newest).0);
}

#[test]
fn a_window_shows_messages_as_they_are_now() {
    let mut fixture = room_of(5, "now");
    let (room, all) = (fixture.room.clone(), fixture.messages.clone());
    fixture.server.edit(&room, ANA, all[1], "the plan we kept", 100_000).unwrap();
    fixture.server.delete(&room, ANA, all[2]).unwrap();
    let (_, frames) = fixture.server.window(&room, ANA, 7, 0, all[4], WindowFrom::Newest).unwrap();
    let records: Vec<_> = pages(&frames).into_iter().flat_map(|page| page.records).collect();
    assert!(!records.iter().any(|record| record.key().0 == all[2]));
    assert!(
        records.iter().any(
            |record| matches!(record, CurrentRecord::Message { cursor, html, edited: true, .. } if *cursor == all[1] && html.contains("we kept"))
        )
    );
}

#[test]
fn only_a_member_with_the_feature_gets_a_window() {
    let mut fixture = room_of(3, "members");
    let room = fixture.room.clone();
    let window = |server: &DurableServer, room: &str, user: &str| server.window(room, user, 1, 0, 100, WindowFrom::Newest);
    assert_eq!(window(&fixture.server, &room, STRANGER), Err(CurrentError::NoSuchRoom));
    assert_eq!(window(&fixture.server, "absent", ANA), Err(CurrentError::NoSuchRoom));

    let request = Request::Window { room, after: 0, before: 100, from: WindowFrom::Newest };
    let bytes = encode(&encode_request(5, &request).unwrap()).unwrap();
    for (user, features, refused) in [(ANA, FEATURE_GAP_REPLAY, E_NOT_ALLOWED), (STRANGER, FEATURE_OLDER_MESSAGES, E_NO_SUCH_ROOM)] {
        let answer = Connection::with_features(user, features).receive_durable(&mut fixture.server, &bytes, 0).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&answer);
        let first = decoder.next_frame().unwrap().unwrap();
        assert_eq!(decode_response(&first).unwrap(), (5, Response::Error { code: refused, detail: String::new() }));
        assert!(decoder.next_frame().unwrap().is_none(), "a refusal carries no pages");
    }
}
