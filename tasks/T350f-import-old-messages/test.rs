//! T350f: a later import reaches a message however many came after it: its edit and its deletion are brought in, and
//! they are still there after a restart.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;

use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::import::{Bundle, BundleMessage, BundleRoom, RoomKind};
use crewcraft_server_core::server::ROOM_LOG_CAPACITY;

const ANA: &str = "ana@example.org";

#[test]
fn a_later_import_reaches_messages_older_than_the_rooms_log() {
    let path = std::env::temp_dir().join(format!("t350f-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let message = |n: usize| BundleMessage {
        room: "team".into(),
        key: format!("m{n}"),
        author: ANA.into(),
        sent_ms: 1_700_000_000_000 + n as u64,
        text: ["first", "second", "third"].get(n).copied().unwrap_or("later").into(),
        reply_to: None,
        edited_ms: None,
        deleted: false,
        files: Vec::new(),
    };
    let mut bundle = Bundle {
        source: "test".into(),
        rooms: vec![BundleRoom { key: "team".into(), kind: RoomKind::Group, name: "Team".into(), members: vec![ANA.into()] }],
        messages: (0..ROOM_LOG_CAPACITY + 10).map(message).collect(),
    };
    let everyone = |_: &str| true;
    let mut server = DurableServer::open(&path).unwrap();
    assert!(server.import(&bundle, &everyone, false).unwrap().ok());

    bundle.messages[0].text = "corrected".into();
    bundle.messages[1].deleted = true;
    let report = server.import(&bundle, &everyone, false).unwrap();
    assert!(report.ok(), "{:?}", report.refusals);
    assert_eq!(report.messages_updated, 2);

    let check = |server: &DurableServer| {
        let found = |word: &str| server.found(ANA, word).len();
        assert_eq!((found("corrected"), found("first"), found("second"), found("third")), (1, 0, 0, 1));
    };
    check(&server);
    drop(server);
    check(&DurableServer::open(&path).unwrap());
    fs::remove_file(&path).unwrap();
}
