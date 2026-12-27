//! A link to a room, or to a message in it (task T498).
//!
//! Owns: its one format, `crewcraft://open?server=<host:port>&room=<short name>&message=<cursor>`, reading it (strict: a
//! malformed link is refused, never repaired) and writing it. Does not own: whether the person may see the place. A link
//! gives nobody access: it says where something is, and the app opens it only for somebody who has the room anyway.
//! Called by: the window (copying a link, opening one), the command-line chat, and whatever else points at a conversation.
//!
//! Rules, as for `invitation`:
//! - The text starts with exactly `crewcraft://open?`. `server` and `room` stand in it once each, `message` at most once,
//!   in any order, and nothing else.
//! - `server` is a host with a port, as an invitation writes it. `room` is 1 to `MAX_ROOM` bytes without control
//!   characters. `message` is a number from 1 without sign or leading zeros.

use std::fmt;

use crate::invitation::{LinkError, decode, encode_into, server_text};

/// The fixed start of every such link.
pub const PREFIX: &str = "crewcraft://open?";
/// The longest link accepted, in bytes.
pub const MAX_LINK: usize = 1024;
/// The longest short name of a room, in bytes.
pub const MAX_ROOM: usize = 200;

/// Where a link leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceLink {
    server: String,
    room: String,
    message: Option<u64>,
}

impl PlaceLink {
    /// A link to `room`, or to the message at the cursor `message` in it, on `server` (`host:port`).
    pub fn new(server: &str, room: &str, message: Option<u64>) -> Result<Self, LinkError> {
        let server = server_text(server)?;
        if room.is_empty() || room.len() > MAX_ROOM || room.chars().any(char::is_control) || message == Some(0) {
            return Err(LinkError::Parameter);
        }
        Ok(Self { server, room: room.to_owned(), message })
    }

    /// Read a link; see the module documentation for what is accepted.
    pub fn parse(text: &str) -> Result<Self, LinkError> {
        if text.is_empty() || text.len() > MAX_LINK {
            return Err(LinkError::Length);
        }
        let query = text.strip_prefix(PREFIX).ok_or(LinkError::Prefix)?;
        let (mut server, mut room, mut message) = (None, None, None);
        for parameter in query.split('&') {
            let (key, value) = parameter.split_once('=').ok_or(LinkError::Parameter)?;
            let slot = match key {
                "server" => &mut server,
                "room" => &mut room,
                "message" => &mut message,
                _ => return Err(LinkError::Parameter),
            };
            if slot.is_some() || value.is_empty() {
                return Err(LinkError::Parameter);
            }
            *slot = Some(decode(value)?);
        }
        let (Some(server), Some(room)) = (server, room) else {
            return Err(LinkError::Parameter);
        };
        let message = message.map(|digits| cursor(&digits).ok_or(LinkError::Parameter)).transpose()?;
        Self::new(&server, &room, message)
    }

    /// The server, `host:port`, its name in small letters.
    pub fn server(&self) -> &str {
        &self.server
    }

    /// Whether the link leads to `server`, however that writes its name.
    pub fn is_on(&self, server: &str) -> bool {
        server_text(server).is_ok_and(|server| server == self.server)
    }

    /// The room's short name, which stays when the room is renamed.
    pub fn room(&self) -> &str {
        &self.room
    }

    /// The message, by its cursor in the room.
    pub fn message(&self) -> Option<u64> {
        self.message
    }
}

fn cursor(digits: &str) -> Option<u64> {
    let plain = digits.bytes().all(|byte| byte.is_ascii_digit()) && !digits.starts_with('0');
    digits.parse().ok().filter(|_| plain)
}

impl fmt::Display for PlaceLink {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut link = PREFIX.to_owned();
        link.push_str("server=");
        encode_into(&mut link, &self.server);
        link.push_str("&room=");
        encode_into(&mut link, &self.room);
        output.write_str(&link)?;
        self.message.map_or(Ok(()), |message| write!(output, "&message={message}"))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_link_reads_back_and_names_its_place() {
        for (server, room, message) in [
            ("chat.example.org:7443", "site-north", None),
            ("192.0.2.10:443", "records.ticket-1024", Some(71)),
            ("[2001:db8::1]:443", "a room & more=100%", Some(u64::MAX)),
        ] {
            let link = PlaceLink::new(server, room, message).unwrap();
            let text = link.to_string();
            assert!(text.bytes().all(|byte| byte.is_ascii_graphic()), "{text}");
            assert_eq!(PlaceLink::parse(&text), Ok(link.clone()), "{text}");
            assert_eq!((link.server(), link.room(), link.message()), (server, room, message));
        }
        let text = "crewcraft://open?server=chat.example.org:7443&room=site-north&message=71";
        assert_eq!(PlaceLink::parse(text).unwrap().to_string(), text);
        let other_order = PlaceLink::parse("crewcraft://open?message=71&room=site-north&server=Chat.Example.org:7443").unwrap();
        assert_eq!(other_order.to_string(), text);
        assert!(other_order.is_on("CHAT.example.org:7443") && !other_order.is_on("chat.example.org:443") && !other_order.is_on(""));
    }

    #[test]
    fn anything_else_is_refused() {
        for bad in [
            "",
            "https://chat.example.org/open?room=a",
            "crewcraft://enroll?server=chat.example.org:1&room=a",
            "crewcraft://open?",
            "crewcraft://open?server=chat.example.org:1",
            "crewcraft://open?room=a",
            "crewcraft://open?server=chat.example.org&room=a",
            "crewcraft://open?server=chat.example.org:1&room=",
            "crewcraft://open?server=chat.example.org:1&room=a&room=b",
            "crewcraft://open?server=chat.example.org:1&room=a&code=b",
            "crewcraft://open?server=chat.example.org:1&room=a&message=0",
            "crewcraft://open?server=chat.example.org:1&room=a&message=07",
            "crewcraft://open?server=chat.example.org:1&room=a&message=+7",
            "crewcraft://open?server=chat.example.org:1&room=a&message=18446744073709551616",
            "crewcraft://open?server=chat.example.org:1&room=a%0Ab",
            "crewcraft://open?server=chat.example.org:1&room=a b",
            "crewcraft://open?server=chat.example.org:1&room=a#b",
        ] {
            assert!(PlaceLink::parse(bad).is_err(), "{bad}");
        }
        let long = format!("crewcraft://open?server=chat.example.org:1&room={}", "a".repeat(MAX_ROOM + 1));
        assert_eq!(PlaceLink::parse(&long), Err(LinkError::Parameter));
        assert_eq!(PlaceLink::parse(&"a".repeat(MAX_LINK + 1)), Err(LinkError::Length));
        assert_eq!(PlaceLink::new("chat.example.org:1", "a", Some(0)), Err(LinkError::Parameter));
    }
}
