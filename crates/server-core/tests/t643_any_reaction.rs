//! T643: any emoji is a reaction too (REQUIREMENTS 2.1, Reactions): beside the six with a name it has its own count, stays
//! after a restart, and one message has at most `MAX_KINDS` different ones. An app that knows only the six passes over
//! the others everywhere: in a room's news, in its pages and in the activity; and cannot send one.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::activity::{ActivityFilter, ActivityKind, decode_snapshot};
use crewcraft_proto::current::{CurrentRecord, decode_page};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more::{self, ANY_REACTION};
use crewcraft_proto::push::{Push, decode_push};
use crewcraft_proto::reaction::{MAX_KINDS, Reaction};
use crewcraft_proto::request::{
    FEATURE_ACTIVITY, FEATURE_GAP_REPLAY, FEATURE_MORE, FEATURE_REACTIONS, Request, Response, decode_response, encode_request,
};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_NOT_ALLOWED, E_TOO_MANY_REACTIONS};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

fn journal(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("t643-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    path
}

fn emoji(text: &str) -> Reaction {
    Reaction::of_emoji(text).unwrap()
}

/// What the server sends an app that agreed to `more`, in answer to `request`.
fn ask(server: &mut DurableServer, who: &str, more: u64, request: &Request, now_ms: u64) -> Vec<Vec<u8>> {
    let mut connection = Connection::with_features(who, FEATURE_REACTIONS | FEATURE_GAP_REPLAY | FEATURE_ACTIVITY | FEATURE_MORE);
    let sent = |request| encode(&encode_request(1, request).unwrap()).unwrap();
    let agrees = Request::MoreFeatures { features: more };
    connection.receive_durable(server, &sent(&agrees), now_ms).unwrap();
    let bytes = connection.receive_durable(server, &sent(request), now_ms).unwrap();
    let mut decoder = Decoder::new();
    decoder.push(&bytes);
    std::iter::from_fn(|| decoder.next_frame().unwrap()).collect()
}

fn react(room: &str, target: u64, reaction: Reaction) -> Request {
    Request::React { room: room.into(), target, reaction, on: true }
}

fn refusal(frames: &[Vec<u8>]) -> Option<u16> {
    match decode_response(&frames[0]).unwrap().1 {
        Response::Error { code, .. } => Some(code),
        _ => None,
    }
}

#[test]
fn any_emoji_is_counted_by_itself_and_stays() {
    let path = journal("stays");
    let (party, rocket) = (emoji("\u{1F389}"), emoji("\u{1F680}"));
    let mut server = DurableServer::open(&path).unwrap();
    let room = server.create_room(ANA, "Project").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    let post = server.post(&room, ANA, "it works", T0).unwrap();
    for (at, (who, reaction)) in [(ANA, party), (BO, party), (BO, rocket), (BO, 1.into())].into_iter().enumerate() {
        assert_eq!(refusal(&ask(&mut server, who, ANY_REACTION, &react(&room, post, reaction), T0 + 1000 * (1 + at as u64))), None);
    }
    server.react(&room, BO, post, rocket, false, T0 + 9000).unwrap();
    drop(server);

    let server = DurableServer::open(&path).unwrap();
    let all: Vec<(Reaction, Vec<String>)> =
        server.server().room(&room).unwrap().reactions(post).into_iter().map(|(reaction, who)| (reaction, who.into_iter().collect())).collect();
    assert_eq!(all, [(1.into(), vec![BO.to_owned()]), (party, vec![ANA.to_owned(), BO.to_owned()])]);
    fs::remove_file(&path).unwrap();
}

#[test]
fn a_message_has_so_many_different_ones() {
    let path = journal("kinds");
    let mut server = DurableServer::open(&path).unwrap();
    let room = server.create_room(ANA, "Project").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    let post = server.post(&room, ANA, "it works", T0).unwrap();
    let kinds: Vec<Reaction> = ('\u{1F400}'..).take(MAX_KINDS + 1).map(|animal| emoji(&animal.to_string())).collect();
    let mut now = T0;
    let mut add = |server: &mut DurableServer, who: &str, reaction| {
        now += 5000;
        refusal(&ask(server, who, ANY_REACTION, &react(&room, post, reaction), now))
    };
    for kind in &kinds[..MAX_KINDS] {
        assert_eq!(add(&mut server, ANA, *kind), None);
    }
    assert_eq!(add(&mut server, ANA, kinds[MAX_KINDS]), Some(E_TOO_MANY_REACTIONS));
    assert_eq!(add(&mut server, ANA, 1.into()), Some(E_TOO_MANY_REACTIONS));
    assert_eq!(add(&mut server, BO, kinds[0]), None, "the same as somebody else's");
    server.react(&room, ANA, post, kinds[1], false, T0 * 2).unwrap();
    assert_eq!(server.react(&room, BO, post, kinds[MAX_KINDS], true, T0 * 2 + 5000).map(|_| ()), Ok(()), "once there is room");
    drop(server);
    assert_eq!(DurableServer::open(&path).unwrap().server().room(&room).unwrap().reactions(post).len(), MAX_KINDS);
    fs::remove_file(&path).unwrap();
}

#[test]
fn an_app_that_knows_only_the_six_passes_over_the_others() {
    let path = journal("older");
    let party = emoji("\u{1F389}");
    let mut server = DurableServer::open(&path).unwrap();
    let room = server.create_room(ANA, "Project").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    let post = server.post(&room, ANA, "it works", T0).unwrap();
    let liked = server.react(&room, BO, post, 1, true, T0 + 1000).unwrap();
    let cheered = server.react(&room, BO, post, party, true, T0 + 2000).unwrap();
    let older = more::ALL & !ANY_REACTION;
    for (more, knows) in [(older, false), (older | ANY_REACTION, true)] {
        let all = if knows { vec![Reaction::from(1), party] } else { vec![1.into()] };
        // The room's news.
        let news = ask(&mut server, ANA, more, &Request::Sync { room: room.clone(), cursor: post }, T0 + 3000);
        let news: Vec<Push> = news.iter().filter_map(|frame| decode_push(frame).ok()).collect();
        let reacted = |cursor, reaction| Push::Reacted { room: room.clone(), cursor, target: post, author: BO.into(), reaction, on: true };
        let second = if knows { reacted(cheered, party) } else { Push::Other { room: room.clone(), cursor: cheered } };
        assert!(news.contains(&reacted(liked, 1.into())) && news.contains(&second), "{news:?}");
        // Its current page.
        let page = ask(&mut server, ANA, more, &Request::Current { room: room.clone() }, T0 + 3000);
        let records: Vec<CurrentRecord> = page.iter().filter_map(|frame| decode_page(frame).ok()).flat_map(|(_, page)| page.records).collect();
        let kinds = |record| if let CurrentRecord::Reaction { reaction, .. } = record { Some(reaction) } else { None };
        assert_eq!(records.into_iter().filter_map(kinds).collect::<Vec<_>>(), all);
        // What concerns the person, the newest first.
        let activity = ask(&mut server, ANA, more, &Request::ListActivity { filter: ActivityFilter::All }, T0 + 3000);
        let snapshot = activity.iter().find_map(|frame| decode_snapshot(frame).ok()).unwrap().1;
        let kinds = |item: &_| if let ActivityKind::Reaction { reaction } = item { Some(*reaction) } else { None };
        assert_eq!(snapshot.items.iter().rev().filter_map(|item| kinds(&item.kind)).collect::<Vec<_>>(), all);
        assert_eq!(usize::from(snapshot.unread), all.len());
        // And it cannot send one.
        let answer = ask(&mut server, ANA, more, &react(&room, post, party), T0 + 60_000);
        assert_eq!(refusal(&answer), (!knows).then_some(E_NOT_ALLOWED));
    }
    fs::remove_file(&path).unwrap();
}
