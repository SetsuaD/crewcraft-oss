//! Media over TCP (task T363d), for people whose network lets no UDP through: ICE over TCP (RFC 6544), where the server
//! waits and the app connects.
//!
//! Owns: the listening socket, when the settings ask for one, and the connections. A connection is a way for the
//! datagrams of a session, like the UDP socket; whose it is, only [`MediaServer`] knows.
//!
//! Anybody can connect. Nobody gets a byte before a session of this server has taken their first datagram, which takes
//! the password that the chat server handed out with the answer. Whoever sends anything else, or nothing, is cut off.

use std::collections::BTreeMap;
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use crewcraft_media_pace::Framed;

use crate::MediaServer;
use crate::config::Settings;

/// How often the connections are looked at.
const TURN: Duration = Duration::from_millis(3);
/// How long a new connection may take until a session takes something from it.
const STRANGE_FOR: Duration = Duration::from_secs(5);
/// How long a connection stays from which no session takes anything any more. A session is heard of every few seconds.
const SILENT_FOR: Duration = Duration::from_secs(30);
/// Connections nobody knows yet, all together. The oldest makes room for the next.
const MAX_STRANGERS: usize = 64;
/// And from one address: an office may be behind one.
const MAX_STRANGERS_FROM_ONE: usize = 16;
/// Connections of sessions.
const MAX_KNOWN: usize = 1_024;
/// Connections accepted in one turn.
const MAX_ACCEPTED: usize = 32;
/// Bytes read from one connection in one turn.
const MAX_READ: usize = 64 << 10;

struct Connection {
    framed: Framed<TcpStream>,
    since: Instant,
    /// When a session last took something from it.
    taken: Option<Instant>,
}

/// The connections people's media comes in and goes out through.
pub struct Streams {
    listener: TcpListener,
    connections: BTreeMap<SocketAddr, Connection>,
    next: Instant,
}

impl Streams {
    /// Listen where `settings` say, if they do, and have `server` name the address to those who join.
    pub fn bind(settings: &Settings, server: &mut MediaServer) -> io::Result<Option<Self>> {
        let Some(listen) = settings.tcp_listen else { return Ok(None) };
        let listener = TcpListener::bind(listen)?;
        listener.set_nonblocking(true)?;
        let bound = listener.local_addr()?;
        let public = settings.tcp_public_address.or_else(|| settings.public_address.map(|public| SocketAddr::new(public.ip(), bound.port())));
        server.set_stream_address(Some(public.unwrap_or(bound)));
        Ok(Some(Self { listener, connections: BTreeMap::new(), next: Instant::now() }))
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// When to come back, while there are connections.
    pub fn next(&self) -> Option<Instant> {
        (!self.connections.is_empty()).then_some(self.next)
    }

    /// Take in who connects and what arrived.
    pub fn turn(&mut self, now: Instant, server: &mut MediaServer) {
        if now < self.next {
            return;
        }
        self.next = now + TURN;
        for _ in 0..MAX_ACCEPTED {
            // An error is that of one connection which is gone already, or of a system that has no more: the next turn
            // tries again.
            let Ok((stream, from)) = self.listener.accept() else { break };
            self.welcome(now, stream, from);
        }
        self.connections.retain(|from, connection| {
            let Connection { framed, since, taken } = connection;
            let read = framed.receive(MAX_READ, &mut |datagram| {
                // Empty ones say nothing (RFC 4571).
                if datagram.is_empty() {
                    return true;
                }
                if server.receive_stream(now, *from, datagram) {
                    *taken = Some(now);
                }
                taken.is_some()
            });
            let quiet = taken.map_or(now >= *since + STRANGE_FOR, |taken| now >= taken + SILENT_FOR);
            read.is_ok() && !quiet && framed.flush().is_ok()
        });
    }

    fn welcome(&mut self, now: Instant, stream: TcpStream, from: SocketAddr) {
        if stream.set_nonblocking(true).is_err() || stream.set_nodelay(true).is_err() {
            return;
        }
        let strangers = || self.connections.iter().filter(|(_, connection)| connection.taken.is_none());
        let from_one = strangers().filter(|(other, _)| other.ip() == from.ip()).count();
        if from_one >= MAX_STRANGERS_FROM_ONE || self.connections.len() - strangers().count() >= MAX_KNOWN {
            return;
        }
        if strangers().count() >= MAX_STRANGERS
            && let Some(oldest) = strangers().min_by_key(|(_, connection)| connection.since).map(|(oldest, _)| *oldest)
        {
            self.connections.remove(&oldest);
        }
        self.connections.insert(from, Connection { framed: Framed::new(stream), since: now, taken: None });
    }

    /// Send a datagram to a session through its connection. Without one it is lost, as on UDP.
    pub fn send(&mut self, to: SocketAddr, datagram: &[u8]) {
        if let Some(connection) = self.connections.get_mut(&to).filter(|connection| connection.taken.is_some()) {
            connection.framed.send(datagram);
            // What fails is found at the next turn.
            let _ = connection.framed.flush();
        }
    }
}
