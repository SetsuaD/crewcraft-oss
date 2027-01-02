//! The media server's end of the chat server's control connection (docs/CALLS.md "Admission", task T360b3): a TCP
//! listener behind mutual TLS that accepts only a client certificate from the configured chat-server CA, reads
//! `crewcraft_proto::media_control` messages, hands each to the serving loop through its intake and acknowledges it
//! (a relayed participant offer is answered with the SDP answer or the reason it was refused, task T360b6).
//!
//! Owns: building the TLS configuration from `[control]` ([`tls_config`]) and the listener ([`ControlListener`]).
//! Calls: `crewcraft-tls` (rustls with ring: the control channel's stack, decided 2026-11-26; the media path stays pure
//! Rust in `crewcraft-media`) and `crewcraft_media::intake::Handle`.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crewcraft_media::config::{ControlSettings, read_file};
use crewcraft_media::intake::Handle;
use crewcraft_media::{JoinError, Limits};
use crewcraft_proto::call_roles::{SHARE, SHOW, SPEAK};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::media_control::{
    ControlMessage, MAX_CONTROL_MESSAGE, REFUSED_CALL_FULL, REFUSED_CREDENTIAL, REFUSED_OFFER, REFUSED_STOPPED, REFUSED_WRONG_CALL, decode_control,
    encode_control,
};
use crewcraft_tls::places::{Place, Places};
use rustls::ServerConfig;

/// The largest certificate or key file read.
const MAX_PEM_BYTES: u64 = 1024 * 1024;
/// How long a TLS handshake may take.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// How often an idle listener or connection looks at the stop flag.
const TICK: Duration = Duration::from_millis(50);
/// Chat-server connections open at once (it keeps one; a reconnect may briefly overlap).
const MAX_CONNECTIONS: usize = 4;
/// Connections that may be in their handshake at once. They never take one of the places above.
const MAX_HANDSHAKES: usize = 16;

/// The TLS configuration `[control]` describes: this server's certificate and key, and the chat-server CA every client
/// certificate must chain to. Files are read next to `media.toml` (`dir`); the key must be owner-only.
pub fn tls_config(dir: &Path, control: &ControlSettings) -> io::Result<Arc<ServerConfig>> {
    let chain = read_file(&dir.join(&control.certificate), MAX_PEM_BYTES, false)?;
    let key = read_file(&dir.join(&control.key), MAX_PEM_BYTES, true)?;
    let ca = read_file(&dir.join(&control.chat_server_ca), MAX_PEM_BYTES, false)?;
    let identity = crewcraft_tls::pem::identity(chain.as_bytes(), key.as_bytes())?;
    let roots = crewcraft_tls::pem::roots(ca.as_bytes())?;
    crewcraft_tls::server_config(identity, roots).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

/// The listening control connection, on its own thread until `stop` is set.
pub struct ControlListener {
    local: SocketAddr,
    thread: JoinHandle<()>,
}

impl ControlListener {
    /// Listen on `listen`, accept chat servers that pass `config`, and hand their messages to `handle`.
    pub fn start(listen: SocketAddr, config: Arc<ServerConfig>, handle: Handle, stop: Arc<AtomicBool>) -> io::Result<Self> {
        let listener = TcpListener::bind(listen)?;
        listener.set_nonblocking(true)?;
        let local = listener.local_addr()?;
        let thread = thread::Builder::new().name("control".into()).spawn(move || listen_until(&listener, &config, &handle, &stop))?;
        Ok(Self { local, thread })
    }

    /// The address it listens on.
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// Wait for the listener to stop (after `stop` is set). Open connections end on their own within a tick.
    pub fn join(self) {
        let _ = self.thread.join();
    }
}

fn listen_until(listener: &TcpListener, config: &Arc<ServerConfig>, handle: &Handle, stop: &Arc<AtomicBool>) {
    let places = Places::new(MAX_CONNECTIONS, MAX_HANDSHAKES);
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((tcp, _)) => {
                let Some(mut place) = places.enter(&tcp) else { continue }; // dropped unanswered
                let (config, handle, stop) = (config.clone(), handle.clone(), stop.clone());
                // A connection that fails its handshake or breaks is simply closed; the chat server reconnects. So is
                // one whose thread cannot be started.
                let _ =
                    thread::Builder::new().name("control-connection".into()).spawn(move || serve_connection(tcp, config, &handle, &stop, &mut place));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(TICK),
            Err(_) => thread::sleep(TICK),
        }
    }
}

fn serve_connection(tcp: TcpStream, config: Arc<ServerConfig>, handle: &Handle, stop: &AtomicBool, place: &mut Place) -> io::Result<()> {
    tcp.set_nonblocking(false)?;
    let accepted = crewcraft_tls::accept(tcp, config, HANDSHAKE).map_err(|e| io::Error::other(e.to_string()))?;
    // The certificate chains to the chat server's CA: only now does it use up one of `MAX_CONNECTIONS`.
    if !place.claim() {
        return Ok(());
    }
    let mut stream = accepted.stream;
    stream.sock.set_read_timeout(Some(TICK))?;
    let mut decoder = Decoder::new();
    let mut buffer = [0u8; 4096];
    while !stop.load(Ordering::Acquire) {
        let read = match stream.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => continue,
            Err(e) => return Err(e),
        };
        decoder.push(buffer.get(..read).unwrap_or_default());
        while let Some(payload) = decoder.next_frame().map_err(|_| io::Error::from(io::ErrorKind::InvalidData))? {
            if payload.len() > MAX_CONTROL_MESSAGE {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let message = decode_control(&payload).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            let reply = match message {
                // Acknowledge a removal only after the serving loop has applied it.
                ControlMessage::DropPerson { seq, call, person } => handle.drop_person(call, &person).then_some(ControlMessage::Ack { seq }),
                ControlMessage::EndCall { seq, call } => handle.end_call(call).then_some(ControlMessage::Ack { seq }),
                ControlMessage::Limits { seq, call, what, people } => handle.limit(call, limits(what, people)).then_some(ControlMessage::Ack { seq }),
                ControlMessage::Groups { seq, call, places } => {
                    handle.set_groups(call, places.into_iter().collect()).then_some(ControlMessage::Ack { seq })
                }
                // A participant's offer, relayed by the chat server (task T360b6): the serving loop admits it or says why not.
                ControlMessage::Join { seq, call, credential, offer } => Some(match handle.join(call, &credential, &offer) {
                    Ok(joined) => ControlMessage::JoinAnswer { seq, answer: joined.answer },
                    Err(error) => ControlMessage::JoinRefused { seq, reason: refusal(error) },
                }),
                ControlMessage::Ack { .. } | ControlMessage::JoinAnswer { .. } | ControlMessage::JoinRefused { .. } => {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            };
            let Some(reply) = reply else {
                return Ok(()); // application was unconfirmed, so the chat server can retry the removal
            };
            let reply = encode_control(&reply).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            stream.write_all(&encode(&reply).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?)?;
            stream.flush()?;
        }
    }
    Ok(())
}

/// What the chat server's bits say.
fn limits(what: u8, people: Vec<String>) -> Limits {
    let only = |part| what & part != 0;
    Limits { microphone: only(SPEAK), camera: only(SHOW), screen: only(SHARE), people: people.into_iter().collect() }
}

/// The reason a refused join is sent back with.
fn refusal(error: JoinError) -> u8 {
    match error {
        JoinError::Offer => REFUSED_OFFER,
        JoinError::Credential(_) => REFUSED_CREDENTIAL,
        JoinError::WrongCall => REFUSED_WRONG_CALL,
        JoinError::CallFull => REFUSED_CALL_FULL,
        JoinError::Stopped => REFUSED_STOPPED,
    }
}
