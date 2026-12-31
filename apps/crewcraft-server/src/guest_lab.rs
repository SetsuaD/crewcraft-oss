//! The HTTPS listener for guests, apart from the staff's. Without a gate it is a lab and only on loopback (task T370f); with
//! `guests.toml` it is the entrance that faces the internet (`public`, task T370p).

mod http;
mod page;
pub mod public;

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::GuestProof;
use crewcraft_strict_toml as toml;
use crewcraft_tls::{DeadlineSocket, Identity};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use zeroize::Zeroizing;

use crate::device_session::RelayRefusal;
use crate::listener::Listener;
use crate::media_link::MediaRelayHandle;
use crate::server_install::read_file;

pub const CONFIG_FILE: &str = "guest-lab.toml";
const CERTIFICATE_FILE: &str = "guest-lab.pem";
const PRIVATE_KEY_FILE: &str = "guest-lab-key.pem";
const SETTINGS_LIMIT: u64 = 4 * 1024;
const PEM_LIMIT: u64 = 64 * 1024;
/// Everybody in a meeting holds a connection while they wait for news.
const CONNECTION_LIMIT: usize = 64;
const DEADLINE: Duration = Duration::from_secs(5);
/// How long a request that waits for news sleeps before it looks again.
const LOOK_AGAIN: Duration = Duration::from_millis(200);

type Stream = StreamOwned<ServerConnection, DeadlineSocket>;

/// Where a guest's WebRTC offer goes: the media server, once the guest's proof is good (task T370e).
pub trait GuestRelay: Send + Sync {
    /// The media server's answer to `offer`, or why there is none.
    fn join_guest(&self, peer: IpAddr, proof: &GuestProof, offer: &str) -> Result<String, RelayRefusal>;
}

impl GuestRelay for MediaRelayHandle {
    fn join_guest(&self, peer: IpAddr, proof: &GuestProof, offer: &str) -> Result<String, RelayRefusal> {
        MediaRelayHandle::join_guest(self, peer, proof, offer)
    }
}

/// Let a moment pass, and say whether the peer still waits. It sends nothing after its request: what comes is its goodbye, and
/// the end of the stream also when the listener stops.
fn still_waits(peer: &TcpStream) -> bool {
    if peer.set_read_timeout(Some(LOOK_AGAIN)).is_err() {
        return false;
    }
    peer.peek(&mut [0]).is_err_and(|error| matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted))
}

struct ConnectionBudget {
    expires: Instant,
    total: u16,
    per_source: BTreeMap<IpAddr, u16>,
}

impl ConnectionBudget {
    fn take(&mut self, peer: IpAddr, now: Instant) -> bool {
        if now >= self.expires {
            self.expires = now + Duration::from_secs(1);
            self.total = 0;
            self.per_source.clear();
        }
        if self.total == 256 {
            return false;
        }
        let count = self.per_source.entry(peer).or_default();
        if *count == 64 {
            return false;
        }
        *count += 1;
        self.total += 1;
        true
    }
}

/// A guest listener with its own HTTPS identity. It shares no staff accept or authentication path.
#[must_use]
pub struct GuestLab {
    listener: Listener,
    authority: String,
    config: Arc<ServerConfig>,
    relay: Option<Arc<dyn GuestRelay>>,
    page: Option<page::Page>,
    /// What stands in front of it when it faces the internet.
    entrance: Option<Arc<public::Entrance>>,
}

impl GuestLab {
    /// Only loopback can be bound. The allowed host is localhost or the listener's literal address.
    pub fn bind(address: SocketAddr, host: &str, identity: Identity) -> io::Result<Self> {
        let host = if host.eq_ignore_ascii_case("localhost") {
            "localhost".to_owned()
        } else {
            match host.parse::<IpAddr>() {
                Ok(IpAddr::V4(ip)) if address.ip() == IpAddr::V4(ip) => ip.to_string(),
                Ok(IpAddr::V6(ip)) if address.ip() == IpAddr::V6(ip) => format!("[{ip}]"),
                _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "guest lab host must match the loopback listener")),
            }
        };
        let capacity = NonZeroUsize::new(CONNECTION_LIMIT).unwrap_or(NonZeroUsize::MIN);
        let listener = Listener::bind(address, capacity)?;
        let port = listener.local_addr()?.port();
        let authority = if port == 443 { host } else { format!("{host}:{port}") };
        let tls = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(identity.0, identity.1)
            .map_err(io::Error::other)?;
        Ok(Self { listener, authority, config: Arc::new(tls), relay: None, page: None, entrance: None })
    }

    /// Send guests' offers to `relay`. Without one, the call goes on without them.
    pub fn with_media(mut self, relay: Arc<dyn GuestRelay>) -> Self {
        self.relay = Some(relay);
        self
    }

    /// Serve the page in `folder`, which `cargo xtask guest-web` builds (task T370l). Without one there is a page that says
    /// what this is, and nothing more.
    pub fn with_page(mut self, folder: &Path) -> io::Result<Self> {
        self.page = Some(page::Page::read(folder)?);
        Ok(self)
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// The host in the addresses of this listener, with its port unless it is HTTPS's own.
    pub fn authority(&self) -> &str {
        &self.authority
    }

    /// Of the entrance that faces the internet; the lab has none.
    pub fn entrance(&self) -> Option<Arc<public::Entrance>> {
        self.entrance.clone()
    }

    /// Run until shutdown with separate TLS and HTTP I/O deadlines and a budget before either.
    pub fn serve(self, shutdown: &AtomicBool, rooms: Arc<Mutex<DurableServer>>, now_ms: impl Fn() -> u64 + Send + Sync + 'static) -> io::Result<()> {
        let Self { listener, authority, config, relay, page, entrance } = self;
        let origin = format!("https://{authority}");
        let budget = Mutex::new(ConnectionBudget { expires: Instant::now(), total: 0, per_source: BTreeMap::new() });
        listener.serve_admitting(shutdown, move |tcp, place| {
            let Ok(peer) = tcp.peer_addr() else { return };
            let peer = peer.ip().to_canonical();
            match &entrance {
                Some(entrance) => entrance.prepare(now_ms()),
                None => {
                    if !peer.is_loopback() || !budget.lock().is_ok_and(|mut state| state.take(peer, Instant::now())) || !place.claim() {
                        return;
                    }
                }
            }
            let (Ok(connection), Ok(watched)) = (ServerConnection::new(config.clone()), tcp.try_clone()) else { return };
            let mut stream = StreamOwned::new(connection, DeadlineSocket::new(tcp, Instant::now() + DEADLINE));
            while stream.conn.is_handshaking() {
                if stream.conn.complete_io(&mut stream.sock).is_err() {
                    return;
                }
            }
            stream.sock.set_deadline(Instant::now() + DEADLINE);
            let desk = http::Desk { rooms: &rooms, relay: relay.as_deref(), now: &now_ms, page: page.as_ref() };
            let front = http::Front { authority: &authority, origin: &origin, public: entrance.is_some() };
            let served = match &entrance {
                Some(entrance) if !entrance.awake(&rooms, now_ms()) => return,
                // The place counts from here: whoever shows no gate never keeps a guest out.
                Some(entrance) => {
                    let mut admit = |gate: &str| entrance.admits(gate, &rooms, now_ms()) && place.claim();
                    http::serve(&mut stream, &front, &mut admit, &desk, peer, &|| still_waits(&watched))
                }
                None => http::serve(&mut stream, &front, &mut |_| false, &desk, peer, &|| still_waits(&watched)),
            };
            if served.is_ok() || entrance.is_none() {
                stream.conn.send_close_notify();
                let _ = stream.flush();
            }
        })
    }
}

/// Guest serving is disabled by default. `guests.toml` turns the public entrance on. A lab listener uses fixed, separate lab
/// PEM files.
pub fn load(data: &Path) -> io::Result<Option<GuestLab>> {
    if let Some(entrance) = public::load(data)? {
        if data.join(CONFIG_FILE).exists() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("take {CONFIG_FILE} away: {} is there too", public::GUESTS_FILE)));
        }
        return Ok(Some(entrance));
    }
    let bytes = match read_file(&data.join(CONFIG_FILE), SETTINGS_LIMIT, false) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
    let doc = toml::parse(text, SETTINGS_LIMIT as usize).map_err(io::Error::other)?;
    doc.check_sections(&["guest-lab"], &[]).map_err(io::Error::other)?;
    let options = doc.require("guest-lab").map_err(io::Error::other)?;
    options.check_keys("guest-lab", &["listen", "host", "page"]).map_err(io::Error::other)?;
    let (address, _) = options.req_str("guest-lab", "listen").map_err(io::Error::other)?;
    let address: SocketAddr = address.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid guest lab listen address"))?;
    if !address.ip().is_loopback() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "guest lab listener must bind to loopback"));
    }
    let (host, _) = options.req_str("guest-lab", "host").map_err(io::Error::other)?;
    let certificate = read_file(&data.join(CERTIFICATE_FILE), PEM_LIMIT, false)?;
    let key = Zeroizing::new(read_file(&data.join(PRIVATE_KEY_FILE), PEM_LIMIT, true)?);
    let identity = crewcraft_tls::pem::identity(&certificate, &key)?;
    let lab = GuestLab::bind(address, host, identity)?;
    match options.opt_str("page").map_err(io::Error::other)? {
        // A name alone is in the data directory.
        Some((folder, _)) => lab.with_page(&data.join(folder)).map(Some),
        None => Ok(Some(lab)),
    }
}
