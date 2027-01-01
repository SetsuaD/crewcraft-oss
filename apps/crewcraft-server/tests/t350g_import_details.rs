//! T350g (docs/IMPORT.md): an imported message keeps what it quoted, who reacted to it, and that it was edited, with the
//! texts it had before; a later import brings those up to date; a dry run counts them and changes nothing; and a bundle
//! that says them wrongly is refused.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crewcraft_proto::current::{CurrentRecord, decode_page};
use crewcraft_proto::frame::Decoder;
use crewcraft_proto::reaction::Reaction;
use crewcraft_server::import_bundle::{read_bundle, report_json};
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::import::Report;
use serde_json::{Value, json};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
/// Has no account.
const CY: &str = "cy@example.com";

fn scratch(tag: &str) -> PathBuf {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("crewcraft-t350g-{tag}-{}-{now}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn message(key: &str, author: &str, minute: u64, text: &str, more: Value) -> Value {
    let mut message = json!({"room": "r", "key": key, "author": author, "sent_ms": 1_700_000_000_000 + minute * 60_000, "text": text});
    message.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    message
}

fn bundle(messages: &[Value]) -> Value {
    json!({"format": "crewcraft-import/1", "source": "test", "messages": messages,
        "rooms": [{"key": "r", "kind": "group", "name": "Plans", "members": [ANA, BO]}]})
}

fn messages() -> Vec<Value> {
    vec![
        message(
            "plan",
            ANA,
            1,
            "launch on Monday",
            json!({"edited_ms": 1_700_000_900_000u64, "earlier": ["launch on Friday", "launch on Sunday"],
                "reactions": [{"author": BO, "reaction": "like"}, {"author": "CY@Example.com", "reaction": "Heart"},
                {"author": ANA, "reaction": "\u{1F389}"}]}),
        ),
        message("yes", BO, 2, "agreed", json!({"quotes": "plan", "edited_ms": 1_700_000_900_000u64})),
        message("gone", CY, 3, "", json!({"deleted": true, "quotes": "plan", "reactions": [{"author": ANA, "reaction": "sad"}]})),
        message("lost", BO, 4, "and this?", json!({"quotes": "never-exported"})),
        message("thread", ANA, 5, "in the thread", json!({"reply_to": "plan", "quotes": "yes"})),
    ]
}

/// Import `value` as an operator would: written to a folder, read back, imported.
fn import(server: &mut DurableServer, dir: &Path, value: &Value, dry_run: bool) -> Report {
    fs::write(dir.join("bundle.json"), serde_json::to_vec(value).unwrap()).unwrap();
    server.import(&read_bundle(dir).unwrap(), &|person: &str| person != CY, dry_run).unwrap()
}

/// What a member's app is shown of the room.
fn records(server: &DurableServer) -> Vec<CurrentRecord> {
    let room = server.archive_room("test", "r").unwrap();
    let mut decoder = Decoder::new();
    decoder.push(&server.current(room, ANA, 1).unwrap().1);
    let mut records = Vec::new();
    while let Some(frame) = decoder.next_frame().unwrap() {
        records.extend(decode_page(&frame).unwrap().1.records);
    }
    records
}

/// Each message's cursor, text and edited mark, oldest first.
fn shown(server: &DurableServer) -> Vec<(u64, String, bool)> {
    let one = |record| match record {
        CurrentRecord::Message { cursor, html, edited, .. } => Some((cursor, html, edited)),
        _ => None,
    };
    records(server).into_iter().filter_map(one).collect()
}

/// Every reaction, as the message's place in `shown`, the reaction and the person.
fn reactions(server: &DurableServer) -> Vec<(usize, Reaction, String)> {
    let room = server.server().room(server.archive_room("test", "r").unwrap()).unwrap();
    let of = |(place, cursor)| {
        let people =
            move |(reaction, people): (Reaction, std::collections::BTreeSet<String>)| people.into_iter().map(move |who| (place, reaction, who));
        room.reactions(cursor).into_iter().flat_map(people)
    };
    shown(server).into_iter().map(|(cursor, _, _)| cursor).enumerate().flat_map(of).collect()
}

#[test]
fn an_import_keeps_quotes_reactions_and_edits() {
    let dir = scratch("keeps");
    let journal = dir.join("journal");
    let mut server = DurableServer::open(&journal).unwrap();
    let dry = import(&mut server, &dir, &bundle(&messages()), true);
    assert!(server.archive_room("test", "r").is_none(), "a dry run changes nothing");
    let report = import(&mut server, &dir, &bundle(&messages()), false);
    assert_eq!(dry, report, "a dry run says what a real one does");
    assert!(report.ok(), "{:?}", report.refusals);
    assert_eq!((report.messages_added, report.reactions_added, report.reactions_taken_back), (5, 3, 0));
    assert_eq!(report.quotes_left_out, ["lost", "thread"], "a message not in the room, and a reply in a thread");
    let written: Value = serde_json::from_str(&report_json(&report, false)).unwrap();
    assert_eq!((&written["reactions_added"], &written["quotes_left_out"]), (&json!(3), &json!(["lost", "thread"])));

    let check = |server: &DurableServer| {
        let shown = shown(server);
        let texts: Vec<(&str, bool)> = shown.iter().map(|(_, text, edited)| (text.as_str(), *edited)).collect();
        assert_eq!(texts, [("launch on Monday", true), ("agreed", true), ("and this?", false), ("in the thread", false)]);
        assert_eq!(
            reactions(server),
            [(0, 1.into(), BO.to_owned()), (0, 2.into(), CY.to_owned()), (0, Reaction::of_emoji("\u{1F389}").unwrap(), ANA.to_owned())]
        );
        let room = server.archive_room("test", "r").unwrap();
        let quote = server.quote_of(room, shown[1].0).unwrap();
        assert_eq!((quote.of, quote.said.unwrap().text.as_str()), (shown[0].0, "launch on Monday"));
        assert!(server.quote_of(room, shown[2].0).is_none());
        // The room's record still holds what the plan said at first.
        let Since::Events(events) = server.server().room(room).unwrap().sync(ANA, 0).unwrap() else { panic!("gap") };
        let said: Vec<&str> = events.iter().map(|(_, event)| event.html.as_str()).filter(|html| html.starts_with("launch")).collect();
        assert_eq!(said, ["launch on Friday", "launch on Sunday", "launch on Monday"]);
    };
    check(&server);
    drop(server);
    let mut server = DurableServer::open(&journal).unwrap();
    check(&server);

    let again = import(&mut server, &dir, &bundle(&messages()), false);
    assert_eq!((again.messages_unchanged, again.messages_updated, again.reactions_added), (5, 0, 0));
    check(&server);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_later_import_brings_reactions_and_quotes_up_to_date() {
    let dir = scratch("later");
    let journal = dir.join("journal");
    let mut server = DurableServer::open(&journal).unwrap();
    import(&mut server, &dir, &bundle(&messages()), false);

    let mut later = messages();
    // Bo's like is taken back and Ana's added; the quote whose message was missing is found; and a reader that does not
    // know reactions leaves them alone.
    later[0]["reactions"] = json!([{"author": CY, "reaction": "heart"}, {"author": ANA, "reaction": "like"}]);
    later[3]["quotes"] = json!("yes");
    let report = import(&mut server, &dir, &bundle(&later), false);
    assert_eq!((report.messages_updated, report.reactions_added, report.reactions_taken_back), (2, 1, 2));
    later[0].as_object_mut().unwrap().remove("reactions");
    assert_eq!(import(&mut server, &dir, &bundle(&later), false).messages_updated, 0);

    let check = |server: &DurableServer| {
        assert_eq!(reactions(server), [(0, 1.into(), ANA.to_owned()), (0, 2.into(), CY.to_owned())]);
        let (room, shown) = (server.archive_room("test", "r").unwrap(), shown(server));
        assert_eq!(server.quote_of(room, shown[2].0).unwrap().of, shown[1].0);
    };
    check(&server);
    drop(server);
    let mut server = DurableServer::open(&journal).unwrap();
    check(&server);

    // Deleted since: its reactions go with it, and the quote of it says nothing any more.
    later[0]["deleted"] = json!(true);
    import(&mut server, &dir, &bundle(&later), false);
    assert_eq!(reactions(&server), []);
    let (room, shown) = (server.archive_room("test", "r").unwrap(), shown(&server));
    assert_eq!(server.quote_of(room, shown[0].0).unwrap().said, None);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_bundle_that_says_them_wrongly_is_refused() {
    let dir = scratch("wrong");
    let read = |more: Value| {
        fs::write(dir.join("bundle.json"), serde_json::to_vec(&bundle(&[message("m", ANA, 1, "words", more)])).unwrap()).unwrap();
        read_bundle(&dir)
    };
    for (more, says) in [
        (json!({"reactions": [{"author": BO, "reaction": "wave"}]}), "message 0 reaction 0: reaction \"wave\" is not one of like, heart"),
        (json!({"reactions": [{"author": BO}]}), "message 0 reaction 0: missing field \"reaction\""),
        (json!({"quotes": 7}), "message 0: quotes is not a string"),
        (json!({"earlier": [7]}), "message 0: an earlier text is not a string"),
    ] {
        let error = read(more).unwrap_err().to_string();
        assert!(error.contains(says), "{error}");
    }
    let mut server = DurableServer::open(&dir.join("journal")).unwrap();
    let many = vec![json!({"author": BO, "reaction": "like"}); 501];
    for more in [json!({"reactions": [{"author": "nobody", "reaction": "like"}]}), json!({"reactions": many}), json!({"earlier": [" "]})] {
        let report = server.import(&read(more).unwrap(), &|_: &str| true, false).unwrap();
        assert_eq!((report.messages_added, report.refusals.len()), (0, 1));
    }
    fs::remove_dir_all(&dir).unwrap();
}
