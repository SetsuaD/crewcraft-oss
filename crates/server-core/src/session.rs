//! A connection from its first byte: the handshake (`proto::handshake`, T133) must come first, and only a client the
//! server welcomed reaches `connection::Connection` (T135). Task T138.

use crewcraft_proto::frame::{FrameError, MAX_FRAME, encode};
use crewcraft_proto::handshake::{Reply, ServerSide, decode_hello, encode_reply, negotiate};
use crewcraft_proto::message::CodecError;

use crate::connection::{ConnError, Connection, DurableConnError};
use crate::durable::{DurableError, DurableServer};
use crate::new_room::People;
use crate::server::Server;

/// Where the session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Waiting for the client's `Hello`.
    Hello,
    /// Welcomed at this protocol version; frames are requests.
    Open { version: u16, features: u32 },
    /// The session has ended (refused, or a fatal error); every later `receive` is `Closed`.
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionError {
    /// The frame layer refused the bytes.
    Frame(FrameError),
    /// The first frame is not a `Hello` (`decode_hello` failed).
    Hello(CodecError),
    /// A fatal error from the open connection.
    Conn(ConnError),
    /// The session is already closed.
    Closed,
}

/// Fatal errors from a session using a durable journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurableSessionError {
    Protocol(SessionError),
    Storage(DurableError),
}

impl From<SessionError> for DurableSessionError {
    fn from(error: SessionError) -> Self {
        Self::Protocol(error)
    }
}

pub struct Session {
    user: String,
    server_side: ServerSide,
    phase: Phase,
    buf: Vec<u8>,
    connection: Option<Connection>,
    /// The signed-in device, when the transport knows it (task T360b2).
    device: Option<u64>,
    /// Whether the server has somewhere to send feedback (task T506).
    takes_feedback: bool,
    /// Whether the server looks behind links (task T579).
    looks_at_links: bool,
    administrator: bool,
    /// A service account's session (task T620e): its connection answers only its allow-list.
    service: bool,
}

impl Session {
    /// A session for an already authenticated user. This handshake only negotiates the protocol.
    pub fn new(user: &str, server_side: ServerSide) -> Self {
        Self {
            user: user.to_string(),
            server_side,
            phase: Phase::Hello,
            buf: Vec::new(),
            connection: None,
            device: None,
            takes_feedback: false,
            looks_at_links: false,
            administrator: false,
            service: false,
        }
    }

    /// The same session, for a service account `user` names (task T620e; `Connection::for_service`).
    pub fn for_service(mut self) -> Self {
        self.service = true;
        self
    }

    /// The same session, for the signed-in `device`: media credentials name it (task T360b2).
    pub fn with_device(mut self, device: Option<u64>) -> Self {
        self.device = device;
        self
    }

    /// The same session, on a server that has somewhere to send feedback, if `takes` (task T506).
    pub fn with_feedback(mut self, takes: bool) -> Self {
        self.takes_feedback = takes;
        self
    }

    /// The same session, on a server that looks behind links, if `looks` (task T579).
    pub fn with_link_previews(mut self, looks: bool) -> Self {
        self.looks_at_links = looks;
        self
    }

    /// The links the connection stopped at, waiting for what is behind them (task T579; `Connection::take_links`).
    pub fn take_links(&mut self) -> Option<crate::connection::PendingLinks> {
        self.connection.as_mut().and_then(|connection| connection.take_links())
    }

    /// The same session, for somebody who is an administrator, if `is` (task T572).
    pub fn with_administrator(mut self, is: bool) -> Self {
        self.administrator = is;
        self
    }

    /// What an administrator asks, which the connection stopped at, waiting for its answer (task T572;
    /// `Connection::take_administer`).
    pub fn take_administer(&mut self) -> Option<crate::connection::PendingAdminister> {
        self.connection.as_mut().and_then(|connection| connection.take_administer())
    }

    /// The `CallOffer` the connection stopped at, waiting to be relayed and answered (task T360b6;
    /// `Connection::take_offer`).
    pub fn take_offer(&mut self) -> Option<crate::connection::PendingOffer> {
        self.connection.as_mut().and_then(|connection| connection.take_offer())
    }

    /// The `RenewCertificate` the connection stopped at, waiting for its answer (task T242;
    /// `Connection::take_renewal`).
    pub fn take_renewal(&mut self) -> Option<crate::connection::PendingRenewal> {
        self.connection.as_mut().and_then(|connection| connection.take_renewal())
    }

    /// The `AppUpdate` or `AppPackage` the connection stopped at, waiting for its answer (task T413a; `Connection::take_app`).
    pub fn take_app(&mut self) -> Option<crate::connection::PendingApp> {
        self.connection.as_mut().and_then(|connection| connection.take_app())
    }

    /// The question about the person's own devices the connection stopped at, waiting for its answer (task T469;
    /// `Connection::take_devices`).
    pub fn take_devices(&mut self) -> Option<crate::connection::PendingDevices> {
        self.connection.as_mut().and_then(|connection| connection.take_devices())
    }

    /// What the person says about the app, which the connection stopped at, waiting for its answer (task T506;
    /// `Connection::take_feedback`).
    pub fn take_feedback(&mut self) -> Option<crate::connection::PendingFeedback> {
        self.connection.as_mut().and_then(|connection| connection.take_feedback())
    }

    /// The codes of the refusals a service's connection was answered since the last call (task T620j;
    /// `Connection::take_refusals`).
    pub fn take_refusals(&mut self) -> Vec<u16> {
        self.connection.as_mut().map(Connection::take_refusals).unwrap_or_default()
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Feed received bytes; returns the bytes to send.
    ///
    /// In `Hello`: bytes are buffered until the first whole frame. It must decode as a `Hello` (`SessionError::Hello`
    /// and the session closes otherwise). The reply is `negotiate(hello, server_side)`, encoded and framed. A `Welcome`
    /// opens the session at its version and features; a `Refuse` closes it after the reply is sent. Bytes after the
    /// `Hello` frame in the same call are handled as `Open` would handle them (if the session opened) or ignored (if it
    /// closed).
    ///
    /// In `Open`: `Connection::receive` for this user. Its fatal error is `SessionError::Conn`, and the session closes.
    ///
    /// In `Closed`: `SessionError::Closed`, nothing sent.
    ///
    /// On any error the session is `Closed` afterwards and no bytes from that call are sent.
    pub fn receive(&mut self, server: &mut Server, bytes: &[u8], now_ms: u64) -> Result<Vec<u8>, SessionError> {
        self.receive_with(bytes, |conn, input| conn.receive(server, input, now_ms).map_err(SessionError::Conn))
    }

    /// Feed bytes from an authenticated client using the persistent journal.
    /// A fatal error closes the session and suppresses all bytes from this call,
    /// including a buffered Welcome. Earlier journaled mutations remain committed.
    /// Reconcile with the room history before retrying an unacknowledged mutation.
    pub fn receive_durable(&mut self, server: &mut DurableServer, bytes: &[u8], now_ms: u64) -> Result<Vec<u8>, DurableSessionError> {
        self.receive_durable_with(server, &crate::new_room::Nobody, bytes, now_ms)
    }

    /// As `receive_durable`, on a server whose people are `people` (task T317).
    pub fn receive_durable_with(
        &mut self,
        server: &mut DurableServer,
        people: &dyn People,
        bytes: &[u8],
        now_ms: u64,
    ) -> Result<Vec<u8>, DurableSessionError> {
        if self.phase != Phase::Closed
            && let Err(error) = server.check_alive()
        {
            self.phase = Phase::Closed;
            self.buf.clear();
            return Err(DurableSessionError::Storage(error));
        }

        self.receive_with(bytes, |conn, input| match conn.receive_durable_with(server, people, input, now_ms) {
            Ok(out) => Ok(out),
            Err(DurableConnError::Protocol(error)) => Err(SessionError::Conn(error).into()),
            Err(DurableConnError::Storage(error)) => Err(DurableSessionError::Storage(error)),
        })
    }

    fn receive_with<E: From<SessionError>>(
        &mut self,
        bytes: &[u8],
        receive: impl FnOnce(&mut Connection, &[u8]) -> Result<Vec<u8>, E>,
    ) -> Result<Vec<u8>, E> {
        let result = match self.phase {
            Phase::Closed => Err(SessionError::Closed.into()),
            Phase::Hello => self.receive_hello(bytes, receive),
            Phase::Open { .. } => self.connection.as_mut().ok_or_else(|| SessionError::Closed.into()).and_then(|conn| receive(conn, bytes)),
        };
        if result.is_err() {
            self.phase = Phase::Closed;
            self.buf.clear();
        }
        result
    }

    fn receive_hello<E: From<SessionError>>(
        &mut self,
        bytes: &[u8],
        receive: impl FnOnce(&mut Connection, &[u8]) -> Result<Vec<u8>, E>,
    ) -> Result<Vec<u8>, E> {
        self.buf.extend_from_slice(bytes);

        // Need at least 4 bytes for the frame header.
        if self.buf.len() < 4 {
            return Ok(Vec::new());
        }

        let header = u32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if header > MAX_FRAME {
            return Err(SessionError::Frame(FrameError::TooLarge(header)).into());
        }
        if self.buf.len() < 4 + header {
            return Ok(Vec::new());
        }

        let payload = self.buf[4..4 + header].to_vec();
        self.buf.drain(..4 + header);

        let hello = decode_hello(&payload).map_err(SessionError::Hello)?;
        let reply = negotiate(&hello, &self.server_side);
        let reply_bytes = encode_reply(&reply).map_err(SessionError::Hello)?;
        let mut out = encode(&reply_bytes).map_err(SessionError::Frame)?;

        match reply {
            Reply::Welcome { version, features, server: _ } => {
                self.phase = Phase::Open { version, features };
                // The connection pushes attachments only when the client agreed to files (task T330c).
                let mut conn = Connection::with_features(&self.user, features)
                    .with_device(self.device)
                    .with_feedback(self.takes_feedback)
                    .with_link_previews(self.looks_at_links)
                    .with_administrator(self.administrator);
                if self.service {
                    conn = conn.for_service();
                }
                // Feed any remaining bytes (from the same call) to the now-open connection.
                if !self.buf.is_empty() {
                    let remaining = std::mem::take(&mut self.buf);
                    out.extend(receive(&mut conn, &remaining)?);
                }
                self.connection = Some(conn);
                Ok(out)
            }
            Reply::Refuse { .. } => {
                self.phase = Phase::Closed;
                self.buf.clear();
                Ok(out)
            }
        }
    }
}
