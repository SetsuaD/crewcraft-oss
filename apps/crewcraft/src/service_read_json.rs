//! What `crewcraft service read` prints (task T622b): one JSON object a line, for the program that runs it.
//!
//! Owns: the words of those lines, which docs/SERVER.md describes to the people who write such programs. Called by
//! `main`. Does not own: the reading itself (`service_cli::read_keeping`).
//!
//! Text from a room is data written by people. As JSON it stays inside its own line whatever is in it, so no message
//! can look like a line of this program's.

use serde_json::json;

use crate::service_cli::RoomChanges;

/// The lines for what was read: one for each message, and the last one, which says where to go on from.
pub fn lines(read: &RoomChanges) -> String {
    let mut out = String::new();
    for row in &read.page.rows {
        let line = json!({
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
        });
        out.push_str(&format!("{line}\n"));
    }
    out.push_str(&format!("{}\n", json!({ "next": read.next, "from": read.page.from, "more": read.page.more })));
    out
}

/// The one line for a refusal, with the server's code.
pub fn refused(code: u16) -> String {
    format!("{}\n", json!({ "refused": code }))
}
