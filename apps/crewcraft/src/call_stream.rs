//! The way to the media server for a network that lets no UDP through (task T363d): one TCP connection, made when the
//! call is not through on UDP in time and the server's answer names an address for it. Called by `call_sound.rs`.
//!
//! Which way the call takes in the end is ICE's to say, which prefers UDP.

use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use crewcraft_call_media::{CallMedia, Datagram, State};
use crewcraft_media_pace::Framed;

/// How long UDP has alone. A call that gets through does so in a fraction of it.
const UDP_FIRST: Duration = Duration::from_millis(1_500);
/// How long the connection may take.
const CONNECTS_IN: Duration = Duration::from_secs(5);
/// Bytes read in one turn, so that a flood cannot keep the thread from the rest.
const MAX_READ: usize = 1 << 20;

enum Way {
    /// From then on, if the call is not through.
    From(Instant),
    Connecting(Receiver<Option<TcpStream>>),
    Open(Framed<TcpStream>),
    /// It could not be made or it is gone; the next session tries again.
    Shut,
}

pub(crate) struct Stream {
    /// The media server, as its answer names it.
    named: SocketAddr,
    /// Where to connect: at the server the chat server named, whatever address the answer has.
    server: SocketAddr,
    way: Way,
}

impl Stream {
    pub fn new(now: Instant, server: IpAddr, named: SocketAddr) -> Self {
        Self { named, server: SocketAddr::new(server, named.port()), way: Way::From(now + UDP_FIRST) }
    }

    /// Make the connection when it is time, and hand `media` what arrived.
    pub fn turn(&mut self, now: Instant, media: &mut CallMedia) {
        match &mut self.way {
            Way::From(begin) if now >= *begin && media.state() == State::Connecting => {
                let (done, made) = mpsc::channel();
                let server = self.server;
                let connect = move || {
                    let _ = done.send(TcpStream::connect_timeout(&server, CONNECTS_IN).ok());
                };
                let started = thread::Builder::new().name("crewcraft-call-tcp".into()).spawn(connect);
                self.way = if started.is_ok() { Way::Connecting(made) } else { Way::Shut };
            }
            Way::Connecting(made) => match made.try_recv() {
                Ok(Some(stream)) => self.way = opened(stream, media).map_or(Way::Shut, Way::Open),
                Err(TryRecvError::Empty) => {}
                Ok(None) | Err(TryRecvError::Disconnected) => self.way = Way::Shut,
            },
            Way::Open(framed) => {
                let named = self.named;
                let read = framed.receive(MAX_READ, &mut |datagram| {
                    media.receive_stream(now, named, datagram);
                    true
                });
                if read.is_err() || framed.flush().is_err() {
                    self.way = Way::Shut;
                }
            }
            Way::From(_) | Way::Shut => {}
        }
    }

    pub fn send(&mut self, datagram: &Datagram) {
        if let Way::Open(framed) = &mut self.way {
            framed.send(&datagram.bytes);
            // What fails is found at the next turn.
            let _ = framed.flush();
        }
    }
}

fn opened(stream: TcpStream, media: &mut CallMedia) -> Option<Framed<TcpStream>> {
    stream.set_nonblocking(true).ok()?;
    stream.set_nodelay(true).ok()?;
    media.stream_opened(stream.local_addr().ok()?).ok()?;
    Some(Framed::new(stream))
}
