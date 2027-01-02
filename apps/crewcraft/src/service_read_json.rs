//! What `crewcraft service read` (task T622b), `service rooms` and `service news` (task T551) print: one JSON object a
//! line, for the program that runs them.
//!
//! Owns: the words of those lines, which docs/SERVER.md describes to the people who write such programs. Called by
//! `main` and `service_news`. Does not own: the reading itself (`service_cli::read_keeping`, `service_news`).
//!
//! Text from a room is data written by people. As JSON it stays inside its own line whatever is in it, so no message
//! can look like a line of this program's.

use crewcraft_proto::look_into::SomeRoom;
use crewcraft_proto::service_read::Row;
use crewcraft_proto::service_rooms::OwnRoom;
use crewcraft_proto::suggestions::{Fate, Told};
use serde_json::{Value, json};

use crate::service_cli::{Looked, RoomChanges};

/// The lines for what was read: one for each message, and the last one, which says where to go on from.
pub fn lines(read: &RoomChanges) -> String {
    let mut out = String::new();
    for row in &read.page.rows {
        out.push_str(&format!("{}\n", message(row)));
    }
    out.push_str(&format!("{}\n", json!({ "next": read.next, "from": read.page.from, "more": read.page.more })));
    out
}

fn message(row: &Row) -> Value {
    json!({
        "message": row.message,
        "changed": row.changed,
        "revision": row.revision,
        "posted_ms": row.posted_ms,
        "edited_ms": row.edited_ms,
        "deleted": row.deleted,
        "files": row.files,
        "author": row.author,
        "parent": row.parent,
        "quoted": row.quoted,
        "text": row.text,
    })
}

/// The line for a changed message of `room`: as in `lines`, its room, and whether that is a direct message with
/// the service.
pub fn news(room: &OwnRoom, row: &Row) -> String {
    let mut line = message(row);
    line["room"] = json!(room.room);
    line["direct"] = json!(room.direct);
    format!("{line}\n")
}

/// The line that says that messages of `room` are not shown: its reading was ended and allowed again in between.
pub fn missed(room: &str) -> String {
    format!("{}\n", json!({ "room": room, "missed": true }))
}

/// The line that says that the messages of `room` come from the start again.
pub fn again(room: &str) -> String {
    format!("{}\n", json!({ "room": room, "again": true }))
}

/// The lines of `service rooms`: one for each room.
pub fn rooms(rooms: &[OwnRoom]) -> String {
    let line = |room: &OwnRoom| {
        format!("{}\n", json!({ "room": room.room, "name": room.name, "direct": room.direct, "reads": room.head.is_some(), "position": room.head }))
    };
    rooms.iter().map(line).collect()
}

/// The lines of `service suggestions` (task T553): one for each, with what became of it.
pub fn suggestions(told: &[Told]) -> String {
    let state = |fate| match fate {
        Fate::Waiting => "waiting",
        Fate::Later => "later",
        Fate::Sent => "sent",
        Fate::Dropped => "dropped",
    };
    let line = |one: &Told| {
        let line = json!({ "suggestion": one.number, "person": one.person, "room": one.room, "key": one.key, "state": state(one.fate) });
        format!("{line}\n")
    };
    told.iter().map(line).collect()
}

/// The lines of `service look <store> rooms` (task T554): one for each room.
pub fn every_room(rooms: &[SomeRoom]) -> String {
    let line = |room: &SomeRoom| {
        let last = Some(room.place.last_ms).filter(|last| *last != 0);
        format!("{}\n", json!({ "room": room.place.room, "name": room.name, "members": room.members, "archive": room.archive, "last_ms": last }))
    };
    rooms.iter().map(line).collect()
}

/// The lines of `service look <store> room` (task T554): one for each message, the oldest first, and the last one, which
/// says whether there are older ones.
pub fn look(looked: &Looked) -> String {
    let mut out = String::new();
    for message in &looked.messages {
        let sent = Some(message.sent_ms).filter(|sent| *sent != 0);
        out.push_str(&format!("{}\n", json!({ "message": message.cursor, "posted_ms": sent, "author": message.author, "text": message.text })));
    }
    out.push_str(&format!("{}\n", json!({ "older": looked.older })));
    out
}

/// The one line for a refusal, with the server's code.
pub fn refused(code: u16) -> String {
    format!("{}\n", json!({ "refused": code }))
}
