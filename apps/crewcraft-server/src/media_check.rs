//! The media server's part of `crewcraft-server health` (task T491): could someone join a call now?
//!
//! Owns: [`MediaCheck`], which asks the media server what it is asked for every person who joins, on a connection of its
//! own, and [`expiring`], which says in time that a certificate of that connection ends.
//! Calls: `media_link` (the connection and the messages). Called by: `health`, for a server with a `media.toml`.
//!
//! The question is a `Join` that nobody can be admitted by: its credential is for call 0, it asks for another call, and
//! neither can exist. A media server that takes this chat server's key, goes by the same name and has the right time
//! answers "for another call"; every media server that relays joins does (task T360b6). So nothing has to be added to
//! the media server, and no call notices.
//!
//! Does not show: that people reach the media server's UDP port. That needs a look from outside.

use std::io;

use crewcraft_media_auth::Issuer;
use crewcraft_proto::media_control::{ControlMessage, REFUSED_CREDENTIAL, REFUSED_WRONG_CALL};
use rustls::pki_types::CertificateDer;
use x509_parser::prelude::parse_x509_certificate;

use crate::media_link::{Endpoint, exchange};

/// Calls are numbered from 1.
const NO_CALL: u64 = 0;
/// An offer of nothing. It has to be readable, because the media server looks at it before the credential.
const NO_OFFER: &str = "v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\n";
/// Certificates are reported this long before they end, or for the last quarter of a shorter life.
const NOTICE_SECS: i64 = 7 * 86_400;

/// Asks the media server of `media.toml` whether people can join calls.
pub struct MediaCheck {
    endpoint: Endpoint,
    issuer: Issuer,
    server_name: String,
    /// This server's certificate for the connection, as it was read when the server started.
    certificate: CertificateDer<'static>,
}

impl MediaCheck {
    pub(crate) fn new(endpoint: Endpoint, issuer: Issuer, server_name: String, certificate: CertificateDer<'static>) -> Self {
        Self { endpoint, issuer, server_name, certificate }
    }

    pub fn run(&self, now_ms: u64) -> Result<(), String> {
        let mine = expiring(&self.certificate, now_ms);
        let failed = |error: io::Error| match &mine {
            // The media server refuses it without a reason, so say it here.
            Some(when @ Expiring::Ended) => format!("this server's certificate for the media server {when}; {RENEW}"),
            _ if closed(&error) => "the media server closed the connection; it may not accept this server's certificate".to_owned(),
            _ => format!("cannot talk to the media server: {error}"),
        };
        let credential =
            self.issuer.issue(NO_CALL, "health", "health", 0, &self.server_name, now_ms).map_err(|_| "the media key cannot sign".to_owned())?;
        let question = ControlMessage::Join { seq: 1, call: u64::MAX, credential, offer: NO_OFFER.to_owned() };
        let mut control = self.endpoint.connect().map_err(failed)?;
        match exchange(&mut control, &question).map_err(failed)? {
            ControlMessage::JoinRefused { seq: 1, reason: REFUSED_WRONG_CALL } => {}
            ControlMessage::JoinRefused { seq: 1, reason: REFUSED_CREDENTIAL } => {
                return Err(
                    "the media server refuses this server's credentials: compare its chat-server-key, its server-name and both clocks".to_owned()
                );
            }
            ControlMessage::JoinRefused { seq: 1, reason } => return Err(format!("the media server admits nobody now (reason {reason})")),
            _ => return Err("the media server gave an answer that makes no sense".to_owned()),
        }
        let theirs = control.conn.peer_certificates().and_then(<[_]>::first).and_then(|certificate| expiring(certificate, now_ms));
        for (whose, when) in [("this server's certificate for the media server", mine), ("the media server's certificate", theirs)] {
            if let Some(when) = when {
                return Err(format!("calls work, but {whose} {when}; {RENEW}"));
            }
        }
        Ok(())
    }
}

/// What to do about a certificate that ends.
const RENEW: &str = "renew it (media-link-cert) and restart both servers";

fn closed(error: &io::Error) -> bool {
    use io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset, UnexpectedEof};
    matches!(error.kind(), BrokenPipe | ConnectionAborted | ConnectionReset | UnexpectedEof)
}

/// How soon a certificate ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Expiring {
    Ended,
    /// In this many hours.
    Within(i64),
}

impl std::fmt::Display for Expiring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Expiring::Ended => f.write_str("has ended"),
            Expiring::Within(hours) if *hours >= 48 => write!(f, "ends in {} days", hours / 24),
            Expiring::Within(hours) => write!(f, "ends in {} hours", hours + 1),
        }
    }
}

/// Whether `certificate` has ended or ends soon. One that cannot be read never got through a handshake.
pub(crate) fn expiring(certificate: &CertificateDer<'_>, now_ms: u64) -> Option<Expiring> {
    let (_, certificate) = parse_x509_certificate(certificate).ok()?;
    let (from, until) = (certificate.validity().not_before.timestamp(), certificate.validity().not_after.timestamp());
    let left = until.saturating_sub(i64::try_from(now_ms / 1000).ok()?);
    let notice = NOTICE_SECS.min(until.saturating_sub(from) / 4);
    match left {
        ..0 => Some(Expiring::Ended),
        _ if left < notice => Some(Expiring::Within(left / 3600)),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;
    const START_MS: u64 = 1_900_000_000_000;

    /// What is said `after` seconds into the life of a certificate good for `life` seconds.
    fn said(life: i64, after: i64) -> Option<String> {
        let ca = crewcraft_pki::Authority::create_root("link", START_MS).unwrap();
        let issued = ca.server_certificate_for("media.example.org", START_MS, life).unwrap();
        let now = START_MS + u64::try_from(after).unwrap() * 1000;
        expiring(&CertificateDer::from(issued.chain[0].clone()), now).map(|when| when.to_string())
    }

    #[test]
    fn a_certificate_is_reported_while_there_is_time_to_renew_it() {
        assert_eq!(said(30 * DAY, 20 * DAY), None);
        assert_eq!(said(30 * DAY, 25 * DAY + 60).unwrap(), "ends in 4 days");
        assert_eq!(said(30 * DAY, 31 * DAY).unwrap(), "has ended");
        // One that is made new every day would otherwise always be reported.
        assert_eq!(said(DAY, DAY / 2), None);
        assert_eq!(said(DAY, DAY - 5400).unwrap(), "ends in 2 hours");
    }
}
