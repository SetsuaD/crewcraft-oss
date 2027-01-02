//! The guests' entrance that faces the internet (docs/plans/EXTERNAL-MEETINGS.md section 3.2). Task T370p.
//!
//! Owns: who gets an answer there at all. A request has to name the gate of a link that is live now; anything else gets no
//! byte, and while no link is live every connection ends after the TLS handshake. Also the settings file `guests.toml`,
//! the key that makes the gates, and the certificate, which is read again when its files change.
//!
//! Called by: `guest_lab` (the listener) and `health`. Calls: `guest_gate` and the rooms of `crewcraft-server-core`.

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guest_gate::GateKey;
use crewcraft_strict_toml as toml;
use rand_core::{OsRng, RngCore};
use rustls::ServerConfig;
use rustls::client::verify_server_name;
use rustls::pki_types::ServerName;
use rustls::server::{ClientHello, ParsedCertificate, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::page::Page;
use super::{GuestLab, http};
use crate::listener::Listener;
use crate::media_check::expiring;
use crate::server_install::{read_file, write_new};

pub const GUESTS_FILE: &str = "guests.toml";
pub const GATE_KEY_FILE: &str = "guest-gate.key";
const SECTION: &str = "guests";
const SETTINGS_LIMIT: u64 = 4 * 1024;
const PEM_LIMIT: u64 = 64 * 1024;
const HTTPS: u16 = 443;
const CONNECTIONS: usize = 256;
/// Everybody behind one address together: several guests may sit in one office.
const PER_ADDRESS: usize = 32;
const MOST_CONNECTIONS: usize = 1024;
/// How often the certificate's files are looked at.
const LOOK_AGAIN_MS: u64 = 60_000;
/// How long it is remembered whether any link is live.
const AWAKE_MS: u64 = 1_000;

fn invalid(what: impl fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("{GUESTS_FILE}: {what}"))
}

fn held<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Used {
    key: Arc<CertifiedKey>,
    /// Of the files it came from.
    digest: [u8; 32],
    looked_ms: u64,
    /// Why the files are not used as they are now.
    problem: Option<String>,
}

/// The certificate browsers see. It is shown only to who asks for the host by name.
pub struct GuestCertificate {
    host: ServerName<'static>,
    chain: PathBuf,
    private: PathBuf,
    used: Mutex<Used>,
}

impl fmt::Debug for GuestCertificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestCertificate").field("host", &self.host).finish_non_exhaustive()
    }
}

type Files = (Vec<u8>, Zeroizing<Vec<u8>>, [u8; 32]);

fn read(chain: &Path, private: &Path) -> io::Result<Files> {
    let named = |path: &Path, error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", path.display()));
    let certificate = read_file(chain, PEM_LIMIT, false).map_err(|error| named(chain, error))?;
    let key = Zeroizing::new(read_file(private, PEM_LIMIT, true).map_err(|error| named(private, error))?);
    let digest = Sha256::new().chain_update(Sha256::digest(&certificate)).chain_update(Sha256::digest(&*key)).finalize().into();
    Ok((certificate, key, digest))
}

/// The key and the certificate, if they belong together and are for `host`.
fn certified(host: &ServerName<'_>, certificate: &[u8], key: &[u8]) -> io::Result<CertifiedKey> {
    let (chain, key) = crewcraft_tls::pem::identity(certificate, key)?;
    let certified = CertifiedKey::from_der(chain, key, &rustls::crypto::ring::default_provider()).map_err(io::Error::other)?;
    let leaf = certified.end_entity_cert().map_err(io::Error::other)?;
    verify_server_name(&ParsedCertificate::try_from(leaf).map_err(io::Error::other)?, host).map_err(io::Error::other)?;
    Ok(certified)
}

impl GuestCertificate {
    fn open(host: ServerName<'static>, chain: PathBuf, private: PathBuf) -> io::Result<Self> {
        let (certificate, key, digest) = read(&chain, &private)?;
        let key = Arc::new(certified(&host, &certificate, &key).map_err(|error| invalid(format!("the certificate: {error}")))?);
        Ok(Self { host, chain, private, used: Mutex::new(Used { key, digest, looked_ms: 0, problem: None }) })
    }

    /// Take what the files hold now, once a minute. Until both fit together the one before stays.
    fn refresh(&self, now_ms: u64) {
        let mut used = held(&self.used);
        if now_ms < used.looked_ms.saturating_add(LOOK_AGAIN_MS) {
            return;
        }
        used.looked_ms = now_ms;
        let taken = read(&self.chain, &self.private).and_then(|(certificate, key, digest)| {
            let new = if digest == used.digest { None } else { Some(certified(&self.host, &certificate, &key)?) };
            Ok((new, digest))
        });
        match taken {
            Ok((new, digest)) => {
                if let Some(key) = new {
                    (used.key, used.digest) = (Arc::new(key), digest);
                    println!("The guests' entrance uses the new certificate.");
                }
                used.problem = None;
            }
            Err(error) => {
                let problem = error.to_string();
                if used.problem.as_ref() != Some(&problem) {
                    eprintln!("crewcraft-server: the guests' certificate cannot be renewed, the one before stays in use: {problem}");
                }
                used.problem = Some(problem);
            }
        }
    }

    /// Whether guests' browsers take the certificate, and will for some days.
    pub fn check(&self, now_ms: u64) -> Result<(), String> {
        self.refresh(now_ms);
        let used = held(&self.used);
        let when = used.key.cert.first().and_then(|leaf| expiring(leaf, now_ms));
        match (&used.problem, when) {
            (Some(problem), _) => Err(format!("the files of the guests' certificate cannot be used: {problem}")),
            (None, Some(when)) => Err(format!("the guests' certificate {when}; put a new one in its place")),
            (None, None) => Ok(()),
        }
    }
}

impl ResolvesServerCert for GuestCertificate {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let asked = ServerName::try_from(hello.server_name()?).ok()?;
        (asked == self.host).then(|| held(&self.used).key.clone())
    }
}

/// What stands in front of the public listener.
pub struct Entrance {
    host: String,
    port: u16,
    gates: GateKey,
    certificate: Arc<GuestCertificate>,
    /// Whether a link was live, and until when to believe it.
    awake: Mutex<(u64, bool)>,
}

impl Entrance {
    pub fn certificate(&self) -> Arc<GuestCertificate> {
        self.certificate.clone()
    }

    /// The gate for a link to `meeting` that ends at `expires_ms`.
    pub fn gate(&self, meeting: u64, expires_ms: u64) -> String {
        self.gates.mint(meeting, expires_ms)
    }

    /// Let the server say in the app where links lead (task T370r).
    pub fn tell(&self, rooms: &mut DurableServer) {
        rooms.set_guest_entrance(self.host.clone(), self.port, self.gates.clone());
    }

    /// Before a connection's handshake.
    pub(super) fn prepare(&self, now_ms: u64) {
        self.certificate.refresh(now_ms);
    }

    /// Whether there is any reason to listen to who connects: a link that is live.
    pub(super) fn awake(&self, rooms: &Mutex<DurableServer>, now_ms: u64) -> bool {
        let mut awake = held(&self.awake);
        if !(awake.0..awake.0.saturating_add(AWAKE_MS)).contains(&now_ms) {
            // While others use the rooms for long, the gate alone decides.
            *awake = (now_ms, http::soon(rooms).map_or(true, |rooms| rooms.any_guest_link_live(now_ms)));
        }
        awake.1
    }

    /// Whether `gate` is of a link that is live.
    pub(super) fn admits(&self, gate: &str, rooms: &Mutex<DurableServer>, now_ms: u64) -> bool {
        // Whoever holds a gate of ours may hear that the server is busy.
        self.gates.check(gate, now_ms).is_ok_and(|meeting| http::soon(rooms).map_or(true, |rooms| rooms.guest_link_live(meeting, now_ms)))
    }
}

fn gate_key(data: &Path) -> io::Result<GateKey> {
    let path = data.join(GATE_KEY_FILE);
    let bytes = match read_file(&path, 32, true) {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut new = Zeroizing::new(vec![0; 32]);
            OsRng.try_fill_bytes(&mut new).map_err(io::Error::other)?;
            write_new(&path, &new)?;
            new
        }
        Err(error) => return Err(io::Error::new(error.kind(), format!("{GATE_KEY_FILE}: {error}"))),
    };
    let key =
        <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("{GATE_KEY_FILE} is damaged")))?;
    Ok(GateKey::from_bytes(key))
}

/// The entrance of `guests.toml` in `data`, bound and ready to serve. `None` without that file.
pub(super) fn load(data: &Path) -> io::Result<Option<GuestLab>> {
    let bytes = match read_file(&data.join(GUESTS_FILE), SETTINGS_LIMIT, false) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let text = std::str::from_utf8(&bytes).map_err(invalid)?;
    let doc = toml::parse(text, SETTINGS_LIMIT as usize).map_err(invalid)?;
    doc.check_sections(&[SECTION], &[]).map_err(invalid)?;
    let options = doc.require(SECTION).map_err(invalid)?;
    options.check_keys(SECTION, &["listen", "host", "certificate", "key", "page", "connections", "connections-per-address"]).map_err(invalid)?;
    let text = |key: &str| options.req_str(SECTION, key).map(|(text, _)| text).map_err(invalid);
    let count = |key: &str, default: usize, most: usize| match options.opt_int(key).map_err(invalid)? {
        None => Ok(default.min(most)),
        Some((count, _)) => {
            usize::try_from(count).ok().filter(|count| (1..=most).contains(count)).ok_or_else(|| invalid(format!("{key} is from 1 to {most}")))
        }
    };
    let address: SocketAddr = text("listen")?.parse().map_err(|_| invalid("listen is an address and a port, such as 0.0.0.0:443"))?;
    let (name, port) = match text("host")?.split_once(':') {
        Some((name, port)) => (name, port.parse().ok().filter(|port| *port != 0).ok_or_else(|| invalid("host has a port that is none"))?),
        None => (text("host")?, HTTPS),
    };
    let host = ServerName::try_from(name.to_ascii_lowercase()).ok().filter(|host| matches!(host, ServerName::DnsName(_)));
    let host = host.ok_or_else(|| invalid("host is the name in the links, such as meet.example.org, with :port when it is not 443"))?;
    let connections = count("connections", CONNECTIONS, MOST_CONNECTIONS)?;
    let share = count("connections-per-address", PER_ADDRESS, connections)?;

    // A name alone is in the data directory.
    let certificate = Arc::new(GuestCertificate::open(host.clone(), data.join(text("certificate")?), data.join(text("key")?))?);
    let page = Page::read(&data.join(text("page")?))?;
    let gates = gate_key(data)?;
    let tls = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_cert_resolver(certificate.clone());
    let places = |count| NonZeroUsize::new(count).unwrap_or(NonZeroUsize::MIN);
    let listener = Listener::bind_network(address, places(connections))?.with_share(places(share));
    let host = host.to_str().into_owned();
    let authority = if port == HTTPS { host.clone() } else { format!("{host}:{port}") };
    let entrance = Entrance { host, port, gates, certificate, awake: Mutex::new((0, false)) };
    Ok(Some(GuestLab { listener, authority, config: Arc::new(tls), relay: None, page: Some(page), entrance: Some(Arc::new(entrance)) }))
}
