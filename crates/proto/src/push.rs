//! Events the server pushes to a client after `Sync`: the payload of a frame (`frame`, T100), next to the replies of
//! `request` (T124). Task T131.
//!
//! Wire format, integers big-endian; `str` is a `u16` byte length then that many bytes of UTF-8 (as in `message`).
//! Every push is `u8 tag | str room | u64 cursor | fields`:
//! - tag 64 `Posted`: `str author | str html | u8 count | count × str mention`
//! - tag 65 `Edited`: `u64 target | str html | u8 count | count × str mention`
//! - tag 66 `Deleted`: `u64 target`
//! - tag 67 `Other` (membership and settings changes): no fields
//! - tag 71 `Threaded` (task T340a): `u64 parent`. Its `cursor` is the reply's own; it follows the reply's `Posted`
//!   (or the `Other` in the place of a deleted reply, task T478) and advances nothing. Only a client that agreed to `request::FEATURE_THREADS` is sent it.
//! - tag 70 `Attached` (task T330c; 68 and 69 stay unassigned): `u8 count (1 to MAX_ATTACHMENTS) | count × (16 file id | str name | u64 size |
//!   u8 has image size | [u32 width | u32 height])`. Its `cursor` is the message's own; it follows that message's
//!   `Posted` and advances nothing. Only a client that agreed to `request::FEATURE_FILES` is sent it.
//! - tag 73 `Archived` (task T350d1): no fields. Sent after a `Sync` of an archive room (docs/IMPORT.md), before its
//!   events; its `cursor` is 0 and it advances nothing.
//! - tag 74 `Sent` (task T350d1): `u64 sent_ms`. The original time of the imported message at `cursor`; it follows
//!   that message's `Posted` and advances nothing. Both only to a client that agreed to `request::FEATURE_ARCHIVE`. In any
//!   other room `Sent` is when the server took the message, to a client that agreed to
//!   `request::FEATURE_MESSAGE_TIMES` (task T439).
//! - tag 75 `CallLine` (task T360a1): `u64 call | u8 ended (0 or 1) | str author | str text (0 to MAX_HTML)`. A call's
//!   history line ("started a call", "call ended ..."), an event of its own that advances the cursor; a client that
//!   did not agree to `request::FEATURE_CALLS` is sent `Other` in its place.
//! - tag 76 `CallState` (task T360a1): `u64 call | u8 video | str started_by | u64 started_ms | u8 count | count × str
//!   participant`. The room's open call, sent after a `Sync` before the room's events (cursor 0, advances nothing),
//!   only with `FEATURE_CALLS`.
//! - tag 77 `CallKeys` (task T360d2): `u64 call | u8 count | count × (str person | 32 X25519 public key)`, the call
//!   keys of the open call's participants; and tag 78 `CallSealed`: `u64 call | str from | u64 kid | u16 length | bytes`,
//!   a sender key sealed to the person syncing. Both follow `CallState` (cursor 0, advance nothing), only with
//!   `request::FEATURE_CALLS`.
//! - tag 93 `CallRung` (task T650): `u64 call | u64 number | str by`: `by` rings this person into the room's open call, and
//!   `number` is larger each time. After its `CallState`, only with `more::CALL_HOLD`.
//! - tag 92 `CallGuests` (task T370k2): `u64 call | u8 count | count × (u64 guest | str name (1 to MAX_GUEST_NAME_BYTES))`,
//!   the guests in the open call of a guest meeting, none of them too. After `CallState` (cursor 0, advances nothing), only
//!   with `more::CALL_GUESTS`.
//! - tag 72 `Reacted` (task T341a): `u64 target | str author | reaction (see `reaction`) | u8 on (0 or 1)`.
//!   An event of its own: it advances the cursor like `Other`. A client that did not agree to
//!   `request::FEATURE_REACTIONS`, or with any other emoji to `more::ANY_REACTION`, is sent `Other` in its place.
//! - tag 79 `Pinned` (task T343): `u64 target | str author | str html | u8 edited (0 or 1)`. The room's current pin
//!   follows every successful Sync when `request::FEATURE_PINS_SAVED` was agreed, including a sync whose event tail
//!   has a gap. Its cursor is the room-head revision and advances no timeline. A zero target with empty fields and
//!   edited=0 means unpinned. Clients refuse older revisions, so stale snapshots cannot undo a later deletion.
//! - tag 80 `ReadState` (task T344): `u64 position | u64 revision | u64 unread`. After every successful Sync with
//!   `request::FEATURE_READ_STATE`, the asking person's current read position, personal revision and unread total.
//!   Its cursor is the room head and advances no timeline. Personal revisions also change when the room head stays
//!   the same. A legacy MarkRead may have placed the position beyond the head, which this snapshot preserves.
//! - tag 81 `Gap` (T345): `u64 after | u64 oldest`. With `request::FEATURE_GAP_REPLAY`, the LAST frame of a
//!   successful Sync whose requested cursor predates the retained tail. Its cursor is the room head; the missing
//!   event interval is after+1 through oldest-1. It advances no timeline and is not a current-state replacement.
//! - tag 84 `Continued` (task T352): `str archive | str author | str text (0 to MAX_HTML)`. The server-built line in a
//!   room that continues the archive room `archive` (docs/REQUIREMENTS.md "Continuing a conversation"), by `author`,
//!   who continued it. An event of its own that advances the cursor; a client that did not agree to
//!   `request::FEATURE_CONTINUE` is sent `Other` in its place.
//! - tag 88 `RoomLine` (task T319a): `str text (0 to MAX_HTML)`. The line the server wrote when someone was added to
//!   the room, removed from it, left it or got another role. It names the people by address, so it has no author field:
//!   an address may be longer than one fits. An event of its own that advances the cursor; a client that did not agree
//!   to `request::FEATURE_MEMBERS` is sent `Other` in its place.
//! - tag 83 `RoomSettings` (task T346): `u64 revision | u8 flags`. With `request::FEATURE_ROOM_SETTINGS`, the asking
//!   person's own pin, mute and hide settings for the room, after every successful Sync and before any `Gap`. Its
//!   cursor is the room head and advances no timeline. Flags are `room_settings::RoomSettings::flags`.
//! - tag 85 `MeetingLine` (task T370a): `u64 meeting | u8 change (1 scheduled, 2 edited, 3 cancelled, 4 lobby) | u64 version |
//!   str author | str text (0 to MAX_HTML)`. A meeting's system line, an event of its own that advances the cursor; a
//!   client that did not agree to `request::FEATURE_MEETINGS` is sent `Other` in its place. Lobby lines also require
//!   `request::FEATURE_GUEST_MEETINGS`.
//! - tag 87 `GuestLobbyState` (T370c): `u64 revision | u32 waiting`, aggregate waiting guests for the room.
//!   Sent after a successful Sync by a client with the guest meeting feature. Its room-head cursor advances nothing.
//!
//! - tag 89 `Quoted` (task T342a): `quote::Quote`. Its `cursor` is the quote reply's own; it follows the reply's
//!   `Posted` and advances nothing. The quote says what the quoted message says now. Only a client that agreed to
//!   `request::FEATURE_QUOTES` is sent it.
//! - tag 90 `Forwarded` (task T440): `forward::Origin`, who wrote the forwarded message at `cursor` and when. It follows
//!   the copy's `Posted` and advances nothing. Only a client that agreed to `request::FEATURE_FORWARD` is sent it.
//! - tag 91 `Marked` (task T441): `u8 importance`, that the message at `cursor` is important (1) or urgent (2). It follows
//!   the message's `Posted` and advances nothing. Only a client that agreed to `request::FEATURE_IMPORTANCE` is sent it.
//!
//! `room` is 1 to `message::MAX_NAME` bytes; `author`, each mention and every other person's address are 1 to
//! `request::MAX_AUTHOR` bytes; `html` is 0 to `MAX_HTML` bytes; at most `MAX_MENTIONS` mentions. A client that did not
//! agree to `request::FEATURE_LONG_ADDRESSES` refuses an address over `MAX_NAME` bytes: `shorten_addresses` first.

use crate::guest::{MAX_GUEST_ENTRIES, MAX_GUEST_NAME_BYTES};
use crate::message::{CodecError, MAX_NAME};
use crate::reaction::Reaction;
use crate::request::MAX_AUTHOR;

/// Below `u16::MAX`, the largest length a `str` prefix can carry. A rendered 4,000-character message is at most about
/// 24 KB even when every character is escaped.
pub const MAX_HTML: usize = 60 * 1024;
pub const MAX_MENTIONS: usize = 32;
/// The tag of `Push::Attached` (task T330c).
pub const ATTACHED: u8 = 70;
/// The tag of `Push::Threaded` (task T340a).
pub const THREADED: u8 = 71;
/// The tags of `Push::Archived` and `Push::Sent` (task T350d1).
pub const ARCHIVED: u8 = 73;
pub const SENT: u8 = 74;
/// The tags of `Push::CallLine` and `Push::CallState` (task T360a1).
pub const CALL_LINE: u8 = 75;
pub const CALL_STATE: u8 = 76;
/// The tags of `Push::CallKeys` and `Push::CallSealed` (task T360d2).
pub const CALL_KEYS: u8 = 77;
pub const CALL_SEALED: u8 = 78;
/// The authoritative room pin snapshot after a sync (task T343).
pub const PINNED: u8 = 79;
/// A snapshot of the asking person's read position and unread count (task T344).
pub const READ_STATE: u8 = 80;
/// An explicit missing event interval, last after the other Sync metadata (T345).
pub const GAP: u8 = 81;
/// The tag of `Push::Continued` (task T352).
pub const CONTINUED: u8 = 84;
/// The asking person's own settings for the room, after a sync (task T346).
pub const ROOM_SETTINGS: u8 = 83;
/// The tag of `Push::MeetingLine` (task T370a).
pub const MEETING_LINE: u8 = 85;
/// The tag of `Push::GuestLobbyState` (T370c).
pub const GUEST_LOBBY_STATE: u8 = 87;
/// The tag of `Push::RoomLine` (task T319a).
pub const ROOM_LINE: u8 = 88;
/// The tag of `Push::Quoted` (task T342a).
pub const QUOTED: u8 = 89;
/// The tag of `Push::Forwarded` (task T440).
pub const FORWARDED: u8 = 90;
/// The tag of `Push::Marked` (task T441).
pub const MARKED: u8 = 91;
/// The tag of `Push::CallGuests` (task T370k2).
pub const CALL_GUESTS: u8 = 92;
/// The tag of `Push::CallRung` (task T650).
pub const CALL_RUNG: u8 = 93;
/// The most participants a `CallState` lists.
pub const MAX_PARTICIPANTS: usize = 255;
/// The tag of `Push::Reacted` (task T341a).
pub const REACTED: u8 = 72;
/// The reactions with a name, by code: code `n` is `REACTIONS[n - 1]` (task T341a). Any other emoji is one too
/// (`reaction::Reaction`, task T643).
pub const REACTIONS: [&str; 6] = ["Like", "Heart", "Laugh", "Surprised", "Sad", "Angry"];

/// The name of reaction `code`, or `None` for a code outside `REACTIONS`.
pub fn reaction_name(code: u8) -> Option<&'static str> {
    REACTIONS.get(usize::from(code).checked_sub(1)?).copied()
}

/// The most files one message carries (task T330c).
pub const MAX_ATTACHMENTS: usize = 10;
/// The longest file name, in bytes (as `request::MAX_FILE_NAME`).
pub const MAX_ATTACHMENT_NAME: usize = 255;

/// One file a message carries (task T330c).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedFile {
    pub file: [u8; 16],
    pub name: String,
    pub size: u64,
    /// Width and height, for an image.
    pub image: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Push {
    /// The asking person's own settings for the room at room head `cursor`; higher revisions are newer (task T346).
    RoomSettings {
        room: String,
        cursor: u64,
        revision: u64,
        settings: crate::room_settings::RoomSettings,
    },
    Gap {
        room: String,
        cursor: u64,
        after: u64,
        oldest: u64,
    },
    /// Personal read metadata at a room head. Revision orders position changes, including a backwards move.
    ReadState {
        room: String,
        cursor: u64,
        position: u64,
        revision: u64,
        unread: u64,
    },
    /// Current pin at room-head revision `cursor`. Zero target and empty fields mean no pin. Advances no timeline.
    Pinned {
        room: String,
        cursor: u64,
        target: u64,
        author: String,
        html: String,
        edited: bool,
    },
    Posted {
        room: String,
        cursor: u64,
        author: String,
        html: String,
        mentions: Vec<String>,
    },
    Edited {
        room: String,
        cursor: u64,
        target: u64,
        html: String,
        mentions: Vec<String>,
    },
    Deleted {
        room: String,
        cursor: u64,
        target: u64,
    },
    Other {
        room: String,
        cursor: u64,
    },
    /// The files the message at `cursor` carries (task T330c).
    Attached {
        room: String,
        cursor: u64,
        files: Vec<AttachedFile>,
    },
    /// The message at `cursor` is a reply in the thread of the message at `parent` (task T340a).
    Threaded {
        room: String,
        cursor: u64,
        parent: u64,
    },
    /// The message at `cursor` quotes an older one in the room (task T342a).
    Quoted {
        room: String,
        cursor: u64,
        quote: crate::quote::Quote,
    },
    /// The message at `cursor` is important or urgent (task T441).
    Marked {
        room: String,
        cursor: u64,
        importance: crate::importance::Importance,
    },
    /// The message at `cursor` was forwarded here from `origin` (task T440).
    Forwarded {
        room: String,
        cursor: u64,
        origin: crate::forward::Origin,
    },
    /// `author` added (`on`) or took back their `reaction` (a code, see `REACTIONS`) on the message at `target`
    /// (task T341a). The event's own cursor is `cursor`.
    Reacted {
        room: String,
        cursor: u64,
        target: u64,
        author: String,
        reaction: Reaction,
        on: bool,
    },
    /// `room` is an archive room: read-only, imported from another system (task T350d1). `cursor` is 0.
    Archived {
        room: String,
        cursor: u64,
    },
    /// The message at `cursor` was sent at `sent_ms` (Unix milliseconds, task T439); an imported one, first sent then in
    /// the system it came from (task T350d1).
    Sent {
        room: String,
        cursor: u64,
        sent_ms: u64,
    },
    /// The line that says this room continues the archive room `archive`, written when `author` continued it (task
    /// T352). The text is the server's.
    Continued {
        room: String,
        cursor: u64,
        archive: String,
        author: String,
        text: String,
    },
    /// The line the server wrote for a change to who is in the room (task T319a). The text is the server's.
    RoomLine {
        room: String,
        cursor: u64,
        text: String,
    },
    /// A call's history line by `author` (task T360a1): its start, or its end (`ended`).
    CallLine {
        room: String,
        cursor: u64,
        call: u64,
        ended: bool,
        author: String,
        text: String,
    },
    /// The room's open call (task T360a1). `cursor` is 0.
    CallState {
        room: String,
        cursor: u64,
        call: u64,
        video: bool,
        started_by: String,
        started_ms: u64,
        participants: Vec<String>,
    },
    /// The call keys of the open call's participants (task T360d2). `cursor` is 0.
    CallKeys {
        room: String,
        cursor: u64,
        call: u64,
        keys: Vec<(String, [u8; 32])>,
    },
    /// The guests in the open call, by number, with the names they gave (task T370k2). `cursor` is 0.
    CallGuests {
        room: String,
        cursor: u64,
        call: u64,
        guests: Vec<(u64, String)>,
    },
    /// `by` rings the person syncing into the open call (task T650). `cursor` is 0.
    CallRung {
        room: String,
        cursor: u64,
        call: u64,
        /// Larger each time somebody rings them into this call.
        number: u64,
        by: String,
    },
    /// `from`'s key `kid` for the call, sealed to the person syncing (task T360d2). `cursor` is 0.
    CallSealed {
        room: String,
        cursor: u64,
        call: u64,
        from: String,
        kid: u64,
        sealed: Vec<u8>,
    },
    /// A meeting's system line by `author` (task T370a): it was scheduled, edited or cancelled, at `version`.
    MeetingLine {
        room: String,
        cursor: u64,
        meeting: u64,
        change: crate::meeting::MeetingChange,
        version: u64,
        author: String,
        text: String,
    },
    /// The current waiting count and lobby revision of the room (T370c). Advances no timeline cursor.
    GuestLobbyState {
        room: String,
        cursor: u64,
        revision: u64,
        waiting: u32,
    },
}

fn write_str(out: &mut Vec<u8>, s: &str, min: usize, max: usize) -> Result<(), CodecError> {
    let b = s.as_bytes();
    if b.len() < min || b.len() > max {
        return Err(CodecError::FieldLength);
    }
    out.extend_from_slice(&(b.len() as u16).to_be_bytes());
    out.extend_from_slice(b);
    Ok(())
}

fn read_string(bytes: &[u8], pos: &mut usize, min: usize, max: usize) -> Result<String, CodecError> {
    if *pos + 2 > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let len = u16::from_be_bytes([bytes[*pos], bytes[*pos + 1]]) as usize;
    *pos += 2;
    if len < min || len > max {
        return Err(CodecError::FieldLength);
    }
    if *pos + len > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let s = std::str::from_utf8(&bytes[*pos..*pos + len]).map_err(|_| CodecError::BadUtf8)?;
    *pos += len;
    Ok(s.to_owned())
}

fn read_u64(bytes: &[u8], pos: &mut usize) -> Result<u64, CodecError> {
    if *pos + 8 > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let value = u64::from_be_bytes([
        bytes[*pos],
        bytes[*pos + 1],
        bytes[*pos + 2],
        bytes[*pos + 3],
        bytes[*pos + 4],
        bytes[*pos + 5],
        bytes[*pos + 6],
        bytes[*pos + 7],
    ]);
    *pos += 8;
    Ok(value)
}

fn read_u8(bytes: &[u8], pos: &mut usize) -> Result<u8, CodecError> {
    if *pos + 1 > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let value = bytes[*pos];
    *pos += 1;
    Ok(value)
}

/// Cut every person's address in `push` to the `MAX_NAME` bytes that a client without `request::FEATURE_LONG_ADDRESSES`
/// reads. Such a client shows the shorter address, where the whole one would end its session.
pub fn shorten_addresses(push: &mut Push) {
    let cut = |address: &mut String| address.truncate(address.floor_char_boundary(MAX_NAME));
    match push {
        Push::Posted { author, mentions, .. } => {
            cut(author);
            mentions.iter_mut().for_each(cut);
        }
        Push::Edited { mentions, .. } => mentions.iter_mut().for_each(cut),
        Push::Reacted { author, .. } | Push::Continued { author, .. } | Push::CallLine { author, .. } | Push::MeetingLine { author, .. } => {
            cut(author)
        }
        Push::CallKeys { keys, .. } => keys.iter_mut().for_each(|(person, _)| cut(person)),
        Push::CallSealed { from, .. } => cut(from),
        Push::CallRung { by, .. } => cut(by),
        Push::CallState { started_by, participants, .. } => {
            cut(started_by);
            participants.iter_mut().for_each(cut);
        }
        // `Pinned`, `Quoted` and `Forwarded` have carried whole addresses since they exist; the others carry none.
        Push::Pinned { .. }
        | Push::Quoted { .. }
        | Push::RoomLine { .. }
        | Push::Gap { .. }
        | Push::RoomSettings { .. }
        | Push::ReadState { .. }
        | Push::Deleted { .. }
        | Push::Other { .. }
        | Push::Archived { .. }
        | Push::GuestLobbyState { .. }
        | Push::CallGuests { .. }
        | Push::Sent { .. }
        | Push::Threaded { .. }
        | Push::Marked { .. }
        | Push::Forwarded { .. }
        | Push::Attached { .. } => {}
    }
}

/// `FieldLength` if a field is outside its range or there are more than `MAX_MENTIONS` mentions.
pub fn encode_push(push: &Push) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    match push {
        Push::Gap { room, cursor, after, oldest } => {
            check_gap(*cursor, *after, *oldest)?;
            out.push(GAP);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&after.to_be_bytes());
            out.extend_from_slice(&oldest.to_be_bytes());
        }
        Push::RoomSettings { room, cursor, revision, settings } => {
            out.push(ROOM_SETTINGS);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&revision.to_be_bytes());
            out.push(settings.flags());
        }
        Push::ReadState { room, cursor, position, revision, unread } => {
            out.push(READ_STATE);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&position.to_be_bytes());
            out.extend_from_slice(&revision.to_be_bytes());
            out.extend_from_slice(&unread.to_be_bytes());
        }
        Push::Pinned { room, cursor, target, author, html, edited } => {
            if (*target == 0 && (!author.is_empty() || !html.is_empty() || *edited)) || (*target != 0 && author.is_empty()) {
                return Err(CodecError::FieldLength);
            }
            out.push(PINNED);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&target.to_be_bytes());
            write_str(&mut out, author, 0, MAX_AUTHOR)?;
            write_str(&mut out, html, 0, MAX_HTML)?;
            out.push(u8::from(*edited));
        }
        Push::Posted { room, cursor, author, html, mentions } => {
            if mentions.len() > MAX_MENTIONS {
                return Err(CodecError::FieldLength);
            }
            out.push(64);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            write_str(&mut out, author, 1, MAX_AUTHOR)?;
            write_str(&mut out, html, 0, MAX_HTML)?;
            out.push(mentions.len() as u8);
            for m in mentions {
                write_str(&mut out, m, 1, MAX_AUTHOR)?;
            }
        }
        Push::Edited { room, cursor, target, html, mentions } => {
            if mentions.len() > MAX_MENTIONS {
                return Err(CodecError::FieldLength);
            }
            out.push(65);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&target.to_be_bytes());
            write_str(&mut out, html, 0, MAX_HTML)?;
            out.push(mentions.len() as u8);
            for m in mentions {
                write_str(&mut out, m, 1, MAX_AUTHOR)?;
            }
        }
        Push::Deleted { room, cursor, target } => {
            out.push(66);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&target.to_be_bytes());
        }
        Push::Other { room, cursor } => {
            out.push(67);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
        }
        Push::Reacted { room, cursor, target, author, reaction, on } => {
            out.push(REACTED);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&target.to_be_bytes());
            write_str(&mut out, author, 1, MAX_AUTHOR)?;
            reaction.write(&mut out)?;
            out.push(u8::from(*on));
        }
        Push::Archived { room, cursor } => {
            out.push(ARCHIVED);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
        }
        Push::Continued { room, cursor, archive, author, text } => {
            out.push(CONTINUED);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            write_str(&mut out, archive, 1, MAX_NAME)?;
            write_str(&mut out, author, 1, MAX_AUTHOR)?;
            write_str(&mut out, text, 0, MAX_HTML)?;
        }
        Push::RoomLine { room, cursor, text } => {
            out.push(ROOM_LINE);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            write_str(&mut out, text, 0, MAX_HTML)?;
        }
        Push::CallLine { room, cursor, call, ended, author, text } => {
            out.push(CALL_LINE);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&call.to_be_bytes());
            out.push(u8::from(*ended));
            write_str(&mut out, author, 1, MAX_AUTHOR)?;
            write_str(&mut out, text, 0, MAX_HTML)?;
        }
        Push::CallKeys { room, cursor, call, keys } => {
            if keys.len() > MAX_PARTICIPANTS {
                return Err(CodecError::FieldLength);
            }
            out.push(CALL_KEYS);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&call.to_be_bytes());
            out.push(keys.len() as u8);
            for (person, key) in keys {
                write_str(&mut out, person, 1, MAX_AUTHOR)?;
                out.extend_from_slice(key);
            }
        }
        Push::CallGuests { room, cursor, call, guests } => {
            if guests.len() > MAX_GUEST_ENTRIES {
                return Err(CodecError::FieldLength);
            }
            out.push(CALL_GUESTS);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&call.to_be_bytes());
            out.push(guests.len() as u8);
            for (guest, name) in guests {
                out.extend_from_slice(&guest.to_be_bytes());
                write_str(&mut out, name, 1, MAX_GUEST_NAME_BYTES)?;
            }
        }
        Push::CallRung { room, cursor, call, number, by } => {
            out.push(CALL_RUNG);
            write_str(&mut out, room, 1, MAX_NAME)?;
            for number in [cursor, call, number] {
                out.extend_from_slice(&number.to_be_bytes());
            }
            write_str(&mut out, by, 1, MAX_AUTHOR)?;
        }
        Push::CallSealed { room, cursor, call, from, kid, sealed } => {
            if sealed.is_empty() || sealed.len() > crate::request::MAX_SEALED {
                return Err(CodecError::FieldLength);
            }
            out.push(CALL_SEALED);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&call.to_be_bytes());
            write_str(&mut out, from, 1, MAX_AUTHOR)?;
            out.extend_from_slice(&kid.to_be_bytes());
            out.extend_from_slice(&(sealed.len() as u16).to_be_bytes());
            out.extend_from_slice(sealed);
        }
        Push::CallState { room, cursor, call, video, started_by, started_ms, participants } => {
            if participants.len() > MAX_PARTICIPANTS {
                return Err(CodecError::FieldLength);
            }
            out.push(CALL_STATE);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&call.to_be_bytes());
            out.push(u8::from(*video));
            write_str(&mut out, started_by, 1, MAX_AUTHOR)?;
            out.extend_from_slice(&started_ms.to_be_bytes());
            out.push(participants.len() as u8);
            for person in participants {
                write_str(&mut out, person, 1, MAX_AUTHOR)?;
            }
        }
        Push::MeetingLine { room, cursor, meeting, change, version, author, text } => {
            out.push(MEETING_LINE);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&meeting.to_be_bytes());
            out.push(change.code());
            out.extend_from_slice(&version.to_be_bytes());
            write_str(&mut out, author, 1, MAX_AUTHOR)?;
            write_str(&mut out, text, 0, MAX_HTML)?;
        }
        Push::GuestLobbyState { room, cursor, revision, waiting } => {
            out.push(GUEST_LOBBY_STATE);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&revision.to_be_bytes());
            out.extend_from_slice(&waiting.to_be_bytes());
        }
        Push::Sent { room, cursor, sent_ms } => {
            out.push(SENT);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&sent_ms.to_be_bytes());
        }
        Push::Threaded { room, cursor, parent } => {
            out.push(THREADED);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&parent.to_be_bytes());
        }
        Push::Quoted { room, cursor, quote } => {
            check_quote(*cursor, quote)?;
            out.push(QUOTED);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            crate::quote::write(&mut out, quote)?;
        }
        Push::Marked { room, cursor, importance } => {
            out.push(MARKED);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.push(importance.code());
        }
        Push::Forwarded { room, cursor, origin } => {
            out.push(FORWARDED);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            crate::forward::write(&mut out, origin)?;
        }
        Push::Attached { room, cursor, files } => {
            if files.is_empty() || files.len() > MAX_ATTACHMENTS {
                return Err(CodecError::FieldLength);
            }
            out.push(ATTACHED);
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.push(files.len() as u8);
            for file in files {
                out.extend_from_slice(&file.file);
                write_str(&mut out, &file.name, 1, MAX_ATTACHMENT_NAME)?;
                out.extend_from_slice(&file.size.to_be_bytes());
                match file.image {
                    None => out.push(0),
                    Some((width, height)) => {
                        out.push(1);
                        out.extend_from_slice(&width.to_be_bytes());
                        out.extend_from_slice(&height.to_be_bytes());
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Decode exactly one push. Errors in the order the bytes are read: the tag (`Truncated`, or `BadKind(tag)` for any
/// other tag), then each field in order: a string's length is checked against its range (`FieldLength`) before its
/// bytes are read, and so is the mention count; `Truncated` when bytes run out; `BadUtf8`; then `TrailingBytes`.
pub fn decode_push(bytes: &[u8]) -> Result<Push, CodecError> {
    if bytes.is_empty() {
        return Err(CodecError::Truncated);
    }
    let tag = bytes[0];
    if !(64..=67).contains(&tag)
        && tag != ATTACHED
        && tag != THREADED
        && tag != REACTED
        && tag != ARCHIVED
        && tag != SENT
        && tag != CALL_LINE
        && tag != CALL_STATE
        && tag != CALL_KEYS
        && tag != CALL_SEALED
        && tag != PINNED
        && tag != READ_STATE
        && tag != GAP
        && tag != CONTINUED
        && tag != ROOM_SETTINGS
        && tag != MEETING_LINE
        && tag != GUEST_LOBBY_STATE
        && tag != ROOM_LINE
        && tag != QUOTED
        && tag != FORWARDED
        && tag != MARKED
        && tag != CALL_GUESTS
        && tag != CALL_RUNG
    {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos: usize = 1;
    let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
    let cursor = read_u64(bytes, &mut pos)?;

    let push = match tag {
        GAP => {
            let after = read_u64(bytes, &mut pos)?;
            let oldest = read_u64(bytes, &mut pos)?;
            check_gap(cursor, after, oldest)?;
            Push::Gap { room, cursor, after, oldest }
        }
        ROOM_SETTINGS => {
            let revision = read_u64(bytes, &mut pos)?;
            let settings = crate::room_settings::RoomSettings::from_flags(read_u8(bytes, &mut pos)?)?;
            Push::RoomSettings { room, cursor, revision, settings }
        }
        READ_STATE => {
            let position = read_u64(bytes, &mut pos)?;
            let revision = read_u64(bytes, &mut pos)?;
            let unread = read_u64(bytes, &mut pos)?;
            Push::ReadState { room, cursor, position, revision, unread }
        }
        PINNED => {
            let target = read_u64(bytes, &mut pos)?;
            let author = read_string(bytes, &mut pos, 0, MAX_AUTHOR)?;
            let html = read_string(bytes, &mut pos, 0, MAX_HTML)?;
            let edited = match read_u8(bytes, &mut pos)? {
                0 => false,
                1 => true,
                other => return Err(CodecError::BadKind(other)),
            };
            if (target == 0 && (!author.is_empty() || !html.is_empty() || edited)) || (target != 0 && author.is_empty()) {
                return Err(CodecError::FieldLength);
            }
            Push::Pinned { room, cursor, target, author, html, edited }
        }
        64 => {
            let author = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
            let html = read_string(bytes, &mut pos, 0, MAX_HTML)?;
            let count = read_u8(bytes, &mut pos)? as usize;
            if count > MAX_MENTIONS {
                return Err(CodecError::FieldLength);
            }
            let mut mentions = Vec::with_capacity(count);
            for _ in 0..count {
                mentions.push(read_string(bytes, &mut pos, 1, MAX_AUTHOR)?);
            }
            Push::Posted { room, cursor, author, html, mentions }
        }
        65 => {
            let target = read_u64(bytes, &mut pos)?;
            let html = read_string(bytes, &mut pos, 0, MAX_HTML)?;
            let count = read_u8(bytes, &mut pos)? as usize;
            if count > MAX_MENTIONS {
                return Err(CodecError::FieldLength);
            }
            let mut mentions = Vec::with_capacity(count);
            for _ in 0..count {
                mentions.push(read_string(bytes, &mut pos, 1, MAX_AUTHOR)?);
            }
            Push::Edited { room, cursor, target, html, mentions }
        }
        66 => {
            let target = read_u64(bytes, &mut pos)?;
            Push::Deleted { room, cursor, target }
        }
        67 => Push::Other { room, cursor },
        THREADED => Push::Threaded { room, cursor, parent: read_u64(bytes, &mut pos)? },
        QUOTED => {
            let quote = crate::quote::read(bytes, &mut pos)?;
            check_quote(cursor, &quote)?;
            Push::Quoted { room, cursor, quote }
        }
        MARKED => Push::Marked { room, cursor, importance: crate::importance::Importance::from_code(read_u8(bytes, &mut pos)?)? },
        FORWARDED => Push::Forwarded { room, cursor, origin: crate::forward::read(bytes, &mut pos)? },
        ARCHIVED => Push::Archived { room, cursor },
        SENT => Push::Sent { room, cursor, sent_ms: read_u64(bytes, &mut pos)? },
        ROOM_LINE => Push::RoomLine { room, cursor, text: read_string(bytes, &mut pos, 0, MAX_HTML)? },
        CONTINUED => {
            let archive = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let author = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
            let text = read_string(bytes, &mut pos, 0, MAX_HTML)?;
            Push::Continued { room, cursor, archive, author, text }
        }
        CALL_LINE => {
            let call = read_u64(bytes, &mut pos)?;
            let ended = match read_u8(bytes, &mut pos)? {
                0 => false,
                1 => true,
                other => return Err(CodecError::BadKind(other)),
            };
            let author = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
            let text = read_string(bytes, &mut pos, 0, MAX_HTML)?;
            Push::CallLine { room, cursor, call, ended, author, text }
        }
        MEETING_LINE => {
            let meeting = read_u64(bytes, &mut pos)?;
            let code = read_u8(bytes, &mut pos)?;
            let change = crate::meeting::MeetingChange::from_code(code).ok_or(CodecError::BadKind(code))?;
            let version = read_u64(bytes, &mut pos)?;
            let author = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
            let text = read_string(bytes, &mut pos, 0, MAX_HTML)?;
            Push::MeetingLine { room, cursor, meeting, change, version, author, text }
        }
        GUEST_LOBBY_STATE => {
            let revision = read_u64(bytes, &mut pos)?;
            let waiting = crate::request::read_u32(bytes, &mut pos)?;
            Push::GuestLobbyState { room, cursor, revision, waiting }
        }
        CALL_KEYS => {
            let call = read_u64(bytes, &mut pos)?;
            let count = usize::from(read_u8(bytes, &mut pos)?);
            let mut keys = Vec::with_capacity(count);
            for _ in 0..count {
                let person = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
                let end = pos.checked_add(32).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
                let mut key = [0u8; 32];
                key.copy_from_slice(&bytes[pos..end]);
                pos = end;
                keys.push((person, key));
            }
            Push::CallKeys { room, cursor, call, keys }
        }
        CALL_GUESTS => {
            let call = read_u64(bytes, &mut pos)?;
            let count = usize::from(read_u8(bytes, &mut pos)?);
            if count > MAX_GUEST_ENTRIES {
                return Err(CodecError::FieldLength);
            }
            let mut guests = Vec::with_capacity(count);
            for _ in 0..count {
                guests.push((read_u64(bytes, &mut pos)?, read_string(bytes, &mut pos, 1, MAX_GUEST_NAME_BYTES)?));
            }
            Push::CallGuests { room, cursor, call, guests }
        }
        CALL_RUNG => {
            let (call, number) = (read_u64(bytes, &mut pos)?, read_u64(bytes, &mut pos)?);
            Push::CallRung { room, cursor, call, number, by: read_string(bytes, &mut pos, 1, MAX_AUTHOR)? }
        }
        CALL_SEALED => {
            let call = read_u64(bytes, &mut pos)?;
            let from = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
            let kid = read_u64(bytes, &mut pos)?;
            let len = (usize::from(read_u8(bytes, &mut pos)?) << 8) | usize::from(read_u8(bytes, &mut pos)?);
            if len == 0 || len > crate::request::MAX_SEALED {
                return Err(CodecError::FieldLength);
            }
            let end = pos.checked_add(len).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
            let sealed = bytes[pos..end].to_vec();
            pos = end;
            Push::CallSealed { room, cursor, call, from, kid, sealed }
        }
        CALL_STATE => {
            let call = read_u64(bytes, &mut pos)?;
            let video = match read_u8(bytes, &mut pos)? {
                0 => false,
                1 => true,
                other => return Err(CodecError::BadKind(other)),
            };
            let started_by = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
            let started_ms = read_u64(bytes, &mut pos)?;
            let count = usize::from(read_u8(bytes, &mut pos)?);
            let mut participants = Vec::with_capacity(count);
            for _ in 0..count {
                participants.push(read_string(bytes, &mut pos, 1, MAX_AUTHOR)?);
            }
            Push::CallState { room, cursor, call, video, started_by, started_ms, participants }
        }
        REACTED => {
            let target = read_u64(bytes, &mut pos)?;
            let author = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
            let reaction = Reaction::read(bytes, &mut pos)?;
            let on = match read_u8(bytes, &mut pos)? {
                0 => false,
                1 => true,
                other => return Err(CodecError::BadKind(other)),
            };
            Push::Reacted { room, cursor, target, author, reaction, on }
        }
        ATTACHED => {
            let count = usize::from(*bytes.get(pos).ok_or(CodecError::Truncated)?);
            pos += 1;
            if count == 0 || count > MAX_ATTACHMENTS {
                return Err(CodecError::FieldLength);
            }
            let mut files = Vec::with_capacity(count);
            for _ in 0..count {
                let end = pos.checked_add(16).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
                let mut file = [0u8; 16];
                file.copy_from_slice(&bytes[pos..end]);
                pos = end;
                let name = read_string(bytes, &mut pos, 1, MAX_ATTACHMENT_NAME)?;
                let size = read_u64(bytes, &mut pos)?;
                let has_image = *bytes.get(pos).ok_or(CodecError::Truncated)?;
                pos += 1;
                let image = match has_image {
                    0 => None,
                    1 => {
                        let width = read_u32(bytes, &mut pos)?;
                        let height = read_u32(bytes, &mut pos)?;
                        Some((width, height))
                    }
                    other => return Err(CodecError::BadKind(other)),
                };
                files.push(AttachedFile { file, name, size, image });
            }
            Push::Attached { room, cursor, files }
        }
        _ => return Err(CodecError::BadKind(tag)),
    };

    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok(push)
}

fn read_u32(bytes: &[u8], pos: &mut usize) -> Result<u32, CodecError> {
    let end = pos.checked_add(4).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
    let value = u32::from_be_bytes([bytes[*pos], bytes[*pos + 1], bytes[*pos + 2], bytes[*pos + 3]]);
    *pos = end;
    Ok(value)
}

fn check_quote(cursor: u64, quote: &crate::quote::Quote) -> Result<(), CodecError> {
    if quote.of < cursor { Ok(()) } else { Err(CodecError::FieldLength) }
}

fn check_gap(head: u64, after: u64, oldest: u64) -> Result<(), CodecError> {
    if oldest > head || oldest.saturating_sub(after) <= 1 { Err(CodecError::FieldLength) } else { Ok(()) }
}

#[cfg(test)]
mod room_settings_tests {
    use super::*;
    use crate::room_settings::RoomSettings;

    #[test]
    fn room_settings_snapshots_round_trip_and_refuse_unknown_flags_cuts_and_extra_bytes() -> Result<(), CodecError> {
        let settings = RoomSettings { pinned: true, hidden: true, ..RoomSettings::default() };
        let snapshot = Push::RoomSettings { room: "room".into(), cursor: 4, revision: u64::MAX, settings };
        let bytes = encode_push(&snapshot)?;
        assert_eq!(decode_push(&bytes)?, snapshot);
        for end in 0..bytes.len() {
            assert!(decode_push(&bytes[..end]).is_err());
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(decode_push(&trailing), Err(CodecError::TrailingBytes));
        let mut unknown = bytes;
        let last = unknown.len() - 1;
        unknown[last] = 16;
        assert_eq!(decode_push(&unknown), Err(CodecError::FieldLength));
        assert!(encode_push(&Push::RoomSettings { room: String::new(), cursor: 0, revision: 0, settings }).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod read_state_tests {
    use super::*;

    #[test]
    fn explicit_gaps_carry_only_a_real_missing_interval_and_refuse_partial_frames() -> Result<(), CodecError> {
        let gap = Push::Gap { room: "room".into(), cursor: 20, after: 2, oldest: 8 };
        let bytes = encode_push(&gap)?;
        assert_eq!(decode_push(&bytes)?, gap);
        for end in 0..bytes.len() {
            assert!(decode_push(&bytes[..end]).is_err());
        }
        let mut trailing = bytes;
        trailing.push(0);
        assert_eq!(decode_push(&trailing), Err(CodecError::TrailingBytes));
        for (after, oldest) in [(2, 3), (8, 2), (u64::MAX, 20), (0, 21)] {
            assert!(encode_push(&Push::Gap { room: "room".into(), cursor: 20, after, oldest }).is_err());
        }
        Ok(())
    }

    #[test]
    fn read_state_preserves_future_legacy_positions_and_refuses_incomplete_or_trailing_fields() -> Result<(), CodecError> {
        let snapshot = Push::ReadState { room: "room".into(), cursor: 3, position: u64::MAX, revision: 7, unread: 0 };
        let bytes = encode_push(&snapshot)?;
        assert_eq!(bytes[0], 80);
        assert_eq!(decode_push(&bytes)?, snapshot);
        for end in 0..bytes.len() {
            assert!(decode_push(&bytes[..end]).is_err());
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(decode_push(&trailing), Err(CodecError::TrailingBytes));
        let mut empty_room = bytes;
        empty_room[1..3].copy_from_slice(&0u16.to_be_bytes());
        assert_eq!(decode_push(&empty_room), Err(CodecError::FieldLength));
        assert!(encode_push(&Push::ReadState { room: String::new(), cursor: 0, position: 0, revision: 0, unread: 0 }).is_err());
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod pinned_tests {
    use super::*;

    #[test]
    fn pinned_snapshots_are_exact_and_refuse_malformed_empty_metadata() {
        for (target, author, html, edited) in [(0, "", "", false), (3, "author", "", true), (3, "author", "<p>current</p>", true)] {
            let push = Push::Pinned { room: "room".into(), cursor: 8, target, author: author.into(), html: html.into(), edited };
            let bytes = encode_push(&push).unwrap();
            assert_eq!(bytes[0], PINNED);
            assert_eq!(decode_push(&bytes).unwrap(), push);
            for end in 0..bytes.len() {
                assert!(decode_push(&bytes[..end]).is_err());
            }
            let mut trailing = bytes.clone();
            trailing.push(0);
            assert_eq!(decode_push(&trailing), Err(CodecError::TrailingBytes));
            let mut bad_bool = bytes;
            let last = bad_bool.len() - 1;
            bad_bool[last] = 2;
            assert_eq!(decode_push(&bad_bool), Err(CodecError::BadKind(2)));
        }
        assert!(
            encode_push(&Push::Pinned { room: "room".into(), cursor: 8, target: 0, author: "author".into(), html: String::new(), edited: false })
                .is_err()
        );
        assert!(
            encode_push(&Push::Pinned { room: "room".into(), cursor: 8, target: 3, author: String::new(), html: "body".into(), edited: false })
                .is_err()
        );
    }
}

#[cfg(test)]
mod continued_tests {
    use super::*;

    #[test]
    fn a_continued_line_refuses_partial_and_trailing_bytes_and_an_empty_archive() -> Result<(), CodecError> {
        let push = Push::Continued {
            room: "old-team-2".into(),
            cursor: 3,
            archive: "old-team".into(),
            author: "ana@example.org".into(),
            text: "continued".into(),
        };
        let bytes = encode_push(&push)?;
        assert_eq!(bytes[0], CONTINUED);
        assert_eq!(decode_push(&bytes)?, push);
        for end in 0..bytes.len() {
            assert!(decode_push(&bytes[..end]).is_err());
        }
        let mut trailing = bytes;
        trailing.push(0);
        assert_eq!(decode_push(&trailing), Err(CodecError::TrailingBytes));
        let empty = Push::Continued { room: "r".into(), cursor: 1, archive: String::new(), author: "a".into(), text: String::new() };
        assert!(encode_push(&empty).is_err());
        Ok(())
    }
}
