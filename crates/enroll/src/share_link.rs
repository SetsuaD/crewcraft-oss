//! A link to a document of a library, for people who are not in its room (task T544).
//!
//! Owns: its one format, `crewcraft://share?server=<host:port>&share=<32 hexadecimal digits>`, reading it (strict, as
//! `place_link` does) and writing it. Does not own: what it opens, for whom and how long, which is the server's to say: only
//! somebody signed in to that server can ask.

use std::fmt;

use crate::invitation::{LinkError, decode, encode_into, server_text};

/// The fixed start of every such link.
pub const PREFIX: &str = "crewcraft://share?";
/// The longest link accepted, in bytes.
pub const MAX_LINK: usize = 1024;

/// Where a link leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareLink {
    server: String,
    share: [u8; 16],
}

impl ShareLink {
    /// A link to `share` on `server` (`host:port`).
    pub fn new(server: &str, share: [u8; 16]) -> Result<Self, LinkError> {
        Ok(Self { server: server_text(server)?, share })
    }

    /// Read a link: `server` and `share` once each, in any order, and nothing else.
    pub fn parse(text: &str) -> Result<Self, LinkError> {
        if text.is_empty() || text.len() > MAX_LINK {
            return Err(LinkError::Length);
        }
        let query = text.strip_prefix(PREFIX).ok_or(LinkError::Prefix)?;
        let (mut server, mut share) = (None, None);
        for parameter in query.split('&') {
            let (key, value) = parameter.split_once('=').ok_or(LinkError::Parameter)?;
            let slot = match key {
                "server" => &mut server,
                "share" => &mut share,
                _ => return Err(LinkError::Parameter),
            };
            if slot.is_some() || value.is_empty() {
                return Err(LinkError::Parameter);
            }
            *slot = Some(decode(value)?);
        }
        let (Some(server), Some(share)) = (server, share) else {
            return Err(LinkError::Parameter);
        };
        Self::new(&server, digits(&share).ok_or(LinkError::Parameter)?)
    }

    /// The server, `host:port`, its name in small letters.
    pub fn server(&self) -> &str {
        &self.server
    }

    /// Whether the link leads to `server`, however that writes its name.
    pub fn is_on(&self, server: &str) -> bool {
        server_text(server).is_ok_and(|server| server == self.server)
    }

    pub fn share(&self) -> [u8; 16] {
        self.share
    }
}

fn digits(text: &str) -> Option<[u8; 16]> {
    let plain = text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    u128::from_str_radix(text, 16).ok().filter(|_| plain).map(u128::to_be_bytes)
}

impl fmt::Display for ShareLink {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut link = PREFIX.to_owned();
        link.push_str("server=");
        encode_into(&mut link, &self.server);
        write!(output, "{link}&share={:032x}", u128::from_be_bytes(self.share))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_link_reads_back() {
        let share = std::array::from_fn(|at| at as u8);
        let text = "crewcraft://share?server=chat.example.org:7443&share=000102030405060708090a0b0c0d0e0f";
        let link = ShareLink::new("Chat.example.org:7443", share).unwrap();
        assert_eq!(link.to_string(), text);
        assert_eq!(ShareLink::parse(text), Ok(link.clone()));
        let other = "crewcraft://share?share=000102030405060708090A0B0C0D0E0F&server=chat.example.org:7443";
        assert_eq!(ShareLink::parse(other), Ok(link.clone()));
        assert!(link.is_on("CHAT.example.org:7443") && !link.is_on("chat.example.org:443"));
    }

    #[test]
    fn anything_else_is_refused() {
        let share = "0".repeat(32);
        let server = "server=chat.example.org:1";
        for bad in [
            String::new(),
            format!("crewcraft://open?{server}&share={share}"),
            format!("crewcraft://share?{server}"),
            format!("crewcraft://share?share={share}"),
            format!("crewcraft://share?{server}&share={share}0"),
            format!("crewcraft://share?{server}&share={}", &share[1..]),
            format!("crewcraft://share?{server}&share=+{}", &share[1..]),
            format!("crewcraft://share?{server}&share={share}&share={share}"),
            format!("crewcraft://share?{server}&share={share}&room=a"),
            format!("crewcraft://share?server=chat.example.org&share={share}"),
            format!("crewcraft://share?{server}&share={share}#a"),
        ] {
            assert!(ShareLink::parse(&bad).is_err(), "{bad}");
        }
    }
}
