//! T370i: the invitation email (docs/plans/EXTERNAL-MEETINGS.md section 4, decision D4 option A). The app saves it
//! as an `.eml` file for the organizer to send from their own mail program. The tests read the message back as a mail
//! program does (RFC 5322 headers, MIME parts, base64) with small readers written here, not with the implementation.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::invitation::{Invitation, InvitationError, Method, Person, ics, message, text};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};

const START_MS: u64 = 1_800_025_200_000;
const STAMP_MS: u64 = 1_799_573_400_000;
const CODE: &str = "ABCDEFGHIJKLMNOPQRSTUVWX";

fn link() -> String {
    format!("https://meet.example.org/m/AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_ABCDE#{CODE}")
}

fn invitation(title: &str) -> Invitation {
    Invitation {
        meeting: Meeting {
            id: 42,
            room: "general".to_owned(),
            version: 1,
            owner: "ana@example.org".to_owned(),
            audience: Audience::Guests,
            start_ms: START_MS,
            duration: 45,
            title: title.to_owned(),
            agenda: "Private agenda".to_owned(),
            state: MeetingState::Scheduled,
        },
        uid_domain: "chat.example.org".to_owned(),
        organizer: Person { name: "Ana Example".to_owned(), email: "ana@example.org".to_owned() },
        guests: vec![
            Person { name: "Ben Guest".to_owned(), email: "ben@example.com".to_owned() },
            Person { name: "Cleo Guest".to_owned(), email: "cleo@example.com".to_owned() },
        ],
        message: "Looking forward to it.".to_owned(),
        link: link(),
        stamp_ms: STAMP_MS,
        offset_seconds: 0,
    }
}

/// Unfolded header fields (name lowercased, value) and the body.
fn split(text: &str) -> (Vec<(String, String)>, String) {
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in head.split("\r\n") {
        if line.starts_with([' ', '\t']) {
            fields.last_mut().unwrap().1.push_str(line);
        } else {
            let (name, value) = line.split_once(':').unwrap();
            fields.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    (fields, body.to_owned())
}

fn field(fields: &[(String, String)], name: &str) -> String {
    let found: Vec<&String> = fields.iter().filter(|(n, _)| n == name).map(|(_, v)| v).collect();
    assert_eq!(found.len(), 1, "expected one {name} header, found {found:?}");
    found[0].clone()
}

/// A parameter of a header value such as `multipart/mixed; boundary="x"`.
fn parameter(value: &str, wanted: &str) -> Option<String> {
    value.split(';').skip(1).find_map(|part| {
        let (name, val) = part.trim().split_once('=')?;
        name.trim().eq_ignore_ascii_case(wanted).then(|| val.trim().trim_matches('"').to_owned())
    })
}

/// The parts of a multipart body: each part's header fields and content.
fn parts(body: &str, boundary: &str) -> Vec<(Vec<(String, String)>, String)> {
    let delimiter = format!("--{boundary}");
    let mut out = Vec::new();
    for chunk in body.split(&delimiter).skip(1) {
        if chunk.starts_with("--") {
            break;
        }
        let chunk = chunk.strip_prefix("\r\n").unwrap();
        let chunk = chunk.strip_suffix("\r\n").unwrap_or(chunk);
        out.push(split(chunk));
    }
    out
}

fn base64_decode(text: &str) -> Vec<u8> {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for byte in text.bytes().filter(|b| !b.is_ascii_whitespace()) {
        if byte == b'=' {
            break;
        }
        let digit = alphabet.iter().position(|&c| c == byte).unwrap_or_else(|| panic!("not base64: {byte}"));
        buffer = (buffer << 6) | u32::try_from(digit).unwrap();
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((buffer >> bits) & 0xFF).unwrap());
        }
    }
    out
}

/// The text/plain and text/calendar parts of a message, wherever they sit in its multipart tree.
fn leaves(fields: &[(String, String)], body: &str) -> Vec<(Vec<(String, String)>, String)> {
    let content_type = field(fields, "content-type");
    if content_type.to_ascii_lowercase().starts_with("multipart/") {
        let boundary = parameter(&content_type, "boundary").unwrap();
        let found = parts(body, &boundary);
        assert!(found.iter().all(|(_, content)| !content.contains(&boundary)), "the boundary appears inside a part");
        found.into_iter().flat_map(|(f, c)| leaves(&f, &c)).collect()
    } else {
        vec![(fields.to_vec(), body.to_owned())]
    }
}

/// Whether a header is present with this value (case ignored).
fn fields_have(fields: &[(String, String)], name: &str, wanted: &str) -> bool {
    fields.iter().any(|(n, v)| n == name && v.eq_ignore_ascii_case(wanted))
}

fn calendar_part(text: &str) -> (String, String) {
    let (fields, body) = split(text);
    let found: Vec<_> =
        leaves(&fields, &body).into_iter().filter(|(f, _)| field(f, "content-type").to_ascii_lowercase().starts_with("text/calendar")).collect();
    assert_eq!(found.len(), 1, "expected one text/calendar part");
    let (part_fields, content) = &found[0];
    assert!(field(part_fields, "content-transfer-encoding").eq_ignore_ascii_case("base64"));
    (field(part_fields, "content-type"), String::from_utf8(base64_decode(content)).unwrap())
}

#[test]
fn the_message_is_a_well_formed_mail() {
    let text = message(&invitation("Planning"), Method::Request).unwrap();
    assert_eq!(text.matches('\n').count(), text.matches("\r\n").count(), "every line ends with CRLF");
    assert_eq!(text.matches('\r').count(), text.matches("\r\n").count(), "no bare CR");
    let (head, _) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.is_ascii(), "headers must be ASCII");
    for line in head.split("\r\n") {
        assert!(line.len() <= 998, "a header line is longer than 998 octets");
    }
    let (fields, _) = split(&text);
    assert!(field(&fields, "from").contains("ana@example.org"));
    let to = field(&fields, "to");
    assert!(to.contains("ben@example.com") && to.contains("cleo@example.com"), "{to}");
    assert!(field(&fields, "subject").contains("Planning"));
    assert!(!field(&fields, "date").is_empty());
    assert!(field(&fields, "message-id").contains("chat.example.org"));
    assert_eq!(field(&fields, "mime-version"), "1.0");
}

#[test]
fn the_calendar_part_is_exactly_the_invitation() {
    let inv = invitation("Planning");
    let (content_type, calendar) = calendar_part(&message(&inv, Method::Request).unwrap());
    assert_eq!(parameter(&content_type, "method").unwrap().to_ascii_uppercase(), "REQUEST");
    assert_eq!(calendar, ics(&inv, Method::Request).unwrap());

    let (content_type, calendar) = calendar_part(&message(&inv, Method::Cancel).unwrap());
    assert_eq!(parameter(&content_type, "method").unwrap().to_ascii_uppercase(), "CANCEL");
    assert_eq!(calendar, ics(&inv, Method::Cancel).unwrap());
}

#[test]
fn the_text_part_carries_the_link_and_the_code_stays_out_of_headers() {
    let text = message(&invitation("Planning"), Method::Request).unwrap();
    let (head, _) = text.split_once("\r\n\r\n").unwrap();
    assert!(!head.contains(CODE), "the guest code reached a header");
    let (fields, body) = split(&text);
    let plain: Vec<_> =
        leaves(&fields, &body).into_iter().filter(|(f, _)| field(f, "content-type").to_ascii_lowercase().starts_with("text/plain")).collect();
    assert_eq!(plain.len(), 1, "expected one text/plain part");
    let (part_fields, content) = &plain[0];
    let base64 = fields_have(part_fields, "content-transfer-encoding", "base64");
    let decoded = if base64 { String::from_utf8(base64_decode(content)).unwrap() } else { content.clone() };
    assert!(decoded.contains(&link()), "the join link must be in the text whole");
    assert!(decoded.contains("Looking forward to it."));
    assert!(!decoded.contains("Private agenda"));
}

#[test]
fn a_cancellation_reads_differently() {
    let inv = invitation("Planning");
    let (request, _) = split(&message(&inv, Method::Request).unwrap());
    let (cancel, _) = split(&message(&inv, Method::Cancel).unwrap());
    assert_ne!(field(&request, "subject"), field(&cancel, "subject"));
}

#[test]
fn a_non_ascii_title_is_an_encoded_word() {
    let text = message(&invitation("Réunion 会议"), Method::Request).unwrap();
    let (head, _) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.is_ascii());
    let (fields, _) = split(&text);
    assert!(field(&fields, "subject").to_ascii_uppercase().contains("=?UTF-8?"), "an RFC 2047 encoded word");
}

#[test]
fn names_and_addresses_cannot_inject_headers() {
    let mut inv = invitation("Planning");
    inv.guests[0].email = "ben@example.com\r\nBcc: mallory@example.com".to_owned();
    assert!(matches!(message(&inv, Method::Request), Err(InvitationError::BadAddress)));

    let mut inv = invitation("Planning");
    inv.organizer.name = "Ana\r\nBcc: mallory@example.com".to_owned();
    if let Ok(text) = message(&inv, Method::Request) {
        let (fields, _) = split(&text);
        assert!(fields.iter().all(|(name, _)| name != "bcc"), "a name injected a header");
        assert!(!text.contains("\r\nBcc:"));
    }
}

#[test]
fn any_name_is_written_in_short_ascii_lines() {
    let mut inv = invitation(&"Réunion 会议 ".repeat(8));
    let names = ["会议 Ångström ".repeat(20), r"Back \ slash".to_owned(), "=?UTF-8?B?QmVu?=".to_owned()];
    inv.guests = names.iter().map(|name| Person { name: name.clone(), email: "ben@example.com".to_owned() }).collect();
    let text = message(&inv, Method::Request).unwrap();
    let (head, _) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.is_ascii() && head.split("\r\n").all(|line| line.len() <= 90), "{head}");
    let (fields, _) = split(&text);
    let to = field(&fields, "to");
    let guests: Vec<&str> = to.split("<ben@example.com>").collect();
    let decode = |words: &str| {
        let words = words.split_whitespace().filter_map(|word| word.strip_prefix("=?UTF-8?B?")?.strip_suffix("?="));
        words.map(|word| String::from_utf8(base64_decode(word)).unwrap()).collect::<String>()
    };
    assert_eq!(decode(guests[0]), names[0]);
    assert!(guests[1].contains(r#""Back \\ slash""#), "{to}");
    assert_eq!(decode(guests[2]), names[2], "a name that looks encoded must be shown as it was typed");
}

#[test]
fn a_cancellation_does_not_ask_anybody_to_join() {
    let (fields, body) = split(&message(&invitation("Planning"), Method::Cancel).unwrap());
    let (_, content) = leaves(&fields, &body).remove(0);
    let text = String::from_utf8(base64_decode(&content)).unwrap();
    assert!(text.contains("cancelled") && text.contains("Looking forward to it.") && !text.contains(CODE), "{text}");
}

/// T370r: the organizer reads their own time, and everybody else can work out theirs.
#[test]
fn the_text_gives_the_time_where_the_organizer_is_and_in_utc() {
    let mut inv = invitation("Planning");
    assert!(text(&inv, Method::Request).unwrap().contains("Fri, 15 January 2027, 15:00 to 15:45 UTC\n"));
    inv.offset_seconds = -6 * 60 * 60;
    assert!(text(&inv, Method::Request).unwrap().contains("Fri, 15 January 2027, 09:00 to 09:45 (UTC-06:00)\nThat is 15:00 UTC.\n"));
    // Where it is another day already.
    inv.offset_seconds = 11 * 60 * 60 + 30 * 60;
    assert!(text(&inv, Method::Request).unwrap().contains("Sat, 16 January 2027, 02:30 to 03:15 (UTC+11:30)\n"));
    inv.offset_seconds = i32::MAX;
    assert_eq!(text(&inv, Method::Request), Err(InvitationError::BadTime));
}
