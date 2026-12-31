//! The link a guest joins a meeting with: `https://<host>/m/<gate>#<code>` (docs/plans/EXTERNAL-MEETINGS.md section
//! 3.1). Task T370j.
//!
//! Owns: [`JoinLink`], built by the app and read back by whoever opens it. The gate is in the path, where the server looks
//! at it before it answers; the code is in the fragment, which a browser never sends.
//!
//! Called by: the app's worker, which builds links, and `meeting_commands`, which reads them. Calls: nothing.

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use crewcraft_proto::guest::GuestCode;

/// The port a link does not name.
const HTTPS: u16 = 443;
/// 32 bytes in unpadded Base64url; the server makes and checks them.
const GATE_LEN: usize = 43;
const MAX_HOST: usize = 253;
const MAX_LABEL: usize = 63;

/// The part of a link that is wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// Not a link that starts with `https://`.
    Scheme,
    Host,
    Port,
    /// The path is not `/m/<gate>`.
    Gate,
    Code,
}

/// Its `Debug` leaves the code out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinLink {
    host: String,
    port: u16,
    gate: String,
    code: GuestCode,
}

/// A DNS name: labels of letters, digits and inner hyphens, with dots between them.
pub(super) fn is_host(host: &str) -> bool {
    let label = |label: &str| {
        let bytes = label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
        bytes && (1..=MAX_LABEL).contains(&label.len()) && !label.starts_with('-') && !label.ends_with('-')
    };
    host.len() <= MAX_HOST && host.split('.').all(label)
}

fn is_gate(gate: &str) -> bool {
    gate.len() == GATE_LEN && gate.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

impl JoinLink {
    pub fn new(host: &str, port: u16, gate: &str, code: &GuestCode) -> Result<Self, LinkError> {
        if !is_host(host) {
            return Err(LinkError::Host);
        }
        if port == 0 {
            return Err(LinkError::Port);
        }
        if !is_gate(gate) {
            return Err(LinkError::Gate);
        }
        if !code.is_valid() {
            return Err(LinkError::Code);
        }
        Ok(Self { host: host.to_ascii_lowercase(), port, gate: gate.to_owned(), code: code.clone() })
    }

    /// Read a link somebody pasted: spaces around it and the case of everything but the gate do not matter. Any part that
    /// a link of ours does not have (a user name, a query, more path) is refused, not left out.
    pub fn parse(text: &str) -> Result<Self, LinkError> {
        let (scheme, rest) = text.trim().split_once("://").ok_or(LinkError::Scheme)?;
        if !scheme.eq_ignore_ascii_case("https") {
            return Err(LinkError::Scheme);
        }
        let (sent, code) = rest.split_once('#').ok_or(LinkError::Code)?;
        let (server, path) = sent.split_once('/').ok_or(LinkError::Gate)?;
        let (host, port) = match server.split_once(':') {
            None => (server, HTTPS),
            // `parse` alone would take a sign.
            Some((host, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => (host, port.parse().map_err(|_| LinkError::Port)?),
            Some(_) => return Err(LinkError::Port),
        };
        let gate = path.strip_prefix("m/").ok_or(LinkError::Gate)?;
        Self::new(host, port, gate, &GuestCode(code.to_ascii_uppercase()))
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn gate(&self) -> &str {
        &self.gate
    }

    /// The number of the meeting, which the gate begins with. Only the server knows whether the rest of it is right.
    pub fn meeting(&self) -> Option<u64> {
        let gate = URL_SAFE_NO_PAD.decode(&self.gate).ok()?;
        gate.first_chunk().map(|number| u64::from_be_bytes(*number))
    }

    pub fn code(&self) -> &GuestCode {
        &self.code
    }
}

impl fmt::Display for JoinLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "https://{}", self.host)?;
        if self.port != HTTPS {
            write!(f, ":{}", self.port)?;
        }
        write!(f, "/m/{}#{}", self.gate, self.code.0)
    }
}
