//! T479: what an imported message said before it was edited is there as the import brought it, for its author, and the same
//! after a restart; an edit whose earlier words the import does not know shows none.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::versions::EarlierVersion;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::import::{Bundle, BundleMessage, BundleRoom, RoomKind};

const T0: u64 = 1_700_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

fn journal(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("t479-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&p);
    p
}

fn message(room: &str, key: &str, author: &str, minute: u64, text: &str) -> BundleMessage {
    BundleMessage {
        room: room.into(),
        key: key.into(),
        author: author.into(),
        sent_ms: T0 + minute * 60_000,
        text: text.into(),
        ..BundleMessage::default()
    }
}

fn earlier(server: &mut DurableServer, room: &str, words: &str, person: &str) -> Option<Vec<EarlierVersion>> {
    let cursor = server.found(ANA, words).first().unwrap().cursor;
    server.earlier_versions(person, room, cursor, 0).ok().map(|page| page.versions)
}

#[test]
fn an_import_brings_the_earlier_words() {
    let path = journal("versions");
    let mut server = DurableServer::open(&path).unwrap();
    let edited = T0 + 600_000;
    let known =
        BundleMessage { earlier: vec!["at nine".into(), "at ten".into()], edited_ms: Some(edited), ..message("ch1", "m1", ANA, 1, "at eleven") };
    let unknown = BundleMessage { edited_ms: Some(edited), ..message("ch1", "m2", ANA, 2, "bring coffee") };
    let room = BundleRoom { key: "ch1".into(), kind: RoomKind::Channel, name: "Plans".into(), members: vec![ANA.into(), BO.into()] };
    let bundle = Bundle { source: "teams".into(), rooms: vec![room], messages: vec![known, unknown] };
    assert!(server.import(&bundle, &|_| true, false).unwrap().ok());
    let room = server.archive_room("teams", "ch1").unwrap().to_owned();

    // The import knows when the last edit was made and not when those before it were.
    let want = [EarlierVersion { until_ms: Some(edited), html: "at ten".into() }, EarlierVersion { until_ms: None, html: "at nine".into() }];
    for _ in 0..2 {
        assert_eq!(earlier(&mut server, &room, "eleven", ANA).unwrap(), want);
        assert_eq!(earlier(&mut server, &room, "coffee", ANA).unwrap(), []);
        assert_eq!(earlier(&mut server, &room, "eleven", BO), None, "nobody moderates an archive");
        drop(server);
        server = DurableServer::open(&path).unwrap();
    }
    fs::remove_file(&path).unwrap();
}
