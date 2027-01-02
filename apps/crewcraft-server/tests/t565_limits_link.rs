//! T565: the media server learns who may do what in a call before anybody's offer reaches it, on every connection anew, and
//! nobody comes into such a call through one that did not take it. The chat server's real link, and a made-up media server.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft_media_auth::Issuer;
use crewcraft_pki::{Authority, LINK_LIFETIME_SECS, ServerIdentity};
use crewcraft_proto::call_acts::CallAct;
use crewcraft_proto::call_roles::{SHARE, SPEAK};
use crewcraft_proto::frame::{encode, read_frame};
use crewcraft_proto::media_control::{ControlMessage, MAX_CONTROL_MESSAGE, decode_control, encode_control};
use crewcraft_server::device_session::{MediaRelay, RelayRefusal};
use crewcraft_server::media_link::{MediaLink, MediaRelayHandle};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::media::MediaIssuer;
use crewcraft_server_core::room::Role;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{RootCertStore, ServerConfig, ServerConnection, StreamOwned};

const HOST: &str = "host@example.org";
const BO: &str = "bo@example.org";
const MEDIA: &str = "media.example.org";
const WAIT: Duration = Duration::from_secs(10);
const OFFER: &str = "fixture offer";
const ANSWER: &str = "fixture media answer";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        // The clock is too coarse to tell two tests apart that start together.
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let nth = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("crewcraft-t565-{}-{nonce}-{nth}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct RelayFixture {
    relay: MediaRelayHandle,
    rooms: Arc<Mutex<DurableServer>>,
    stopped: Arc<AtomicBool>,
    task: Option<JoinHandle<()>>,
    tls: Arc<ServerConfig>,
    address: SocketAddr,
    listener: TcpListener,
    now: u64,
    call: u64,
    room: String,
    _scratch: Scratch,
}

fn identity(cert: ServerIdentity) -> crewcraft_tls::Identity {
    (cert.chain.into_iter().map(CertificateDer::from).collect(), PrivatePkcs8KeyDer::from(cert.key_pkcs8).into())
}

impl RelayFixture {
    fn new() -> Self {
        let now = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap();
        let ca = Authority::create_root("Fixture link CA", now).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(ca.certificate().to_vec())).unwrap();
        let server = identity(ca.server_certificate_for(MEDIA, now, LINK_LIFETIME_SECS).unwrap());
        let client = identity(ca.client_certificate("Fixture chat server", now, LINK_LIFETIME_SECS).unwrap());
        let tls = crewcraft_tls::server_config(server, roots.clone()).unwrap();
        let client_tls = crewcraft_tls::client_config(roots, Some(client)).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let link = MediaLink::new(address, ServerName::try_from(MEDIA).unwrap(), client_tls);
        let relay = link.relay();

        let scratch = Scratch::new();
        let mut rooms = DurableServer::open(&scratch.0.join("rooms")).unwrap();
        let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
        rooms.set_media(MediaIssuer::new(issuer, MEDIA, "media.example.org:3478"));
        let room = rooms.create_room(HOST, "Limits").unwrap();
        rooms.add_member(&room, HOST, BO, Role::Member).unwrap();
        let call = rooms.call_start(&room, HOST, false, now).unwrap();
        rooms.call_join(&room, BO, call, now).unwrap();
        let rooms = Arc::new(Mutex::new(rooms));
        let stopped = Arc::new(AtomicBool::new(false));
        let task = {
            let rooms = rooms.clone();
            let stopped = stopped.clone();
            thread::spawn(move || link.run(&|| stopped.load(Ordering::Acquire), &rooms, &|| now))
        };
        Self { relay, rooms, stopped, task: Some(task), tls, address, listener, now, call, room, _scratch: scratch }
    }

    fn start_offer(
        &self,
        offer: impl FnOnce(MediaRelayHandle) -> Result<String, RelayRefusal> + Send + 'static,
    ) -> Receiver<Result<String, RelayRefusal>> {
        let (send, receive) = mpsc::channel();
        let (starting, started) = mpsc::sync_channel(0);
        let relay = self.relay.clone();
        thread::spawn(move || {
            let _ = starting.send(());
            let _ = send.send(offer(relay));
        });
        started.recv_timeout(WAIT).unwrap();
        receive
    }

    fn accept_tcp(&self) -> TcpStream {
        let listener = self.listener.try_clone().unwrap();
        let (send, receive) = mpsc::channel();
        let task = thread::spawn(move || {
            let _ = send.send(listener.accept().map(|(tcp, _)| tcp));
        });
        let accepted = receive.recv_timeout(WAIT);
        if accepted.is_err() {
            // Wake the accept thread even if a broken relay never connected.
            let _ = TcpStream::connect_timeout(&self.address, WAIT);
        }
        task.join().unwrap();
        accepted.unwrap().unwrap()
    }

    fn accept_tls(&self, tcp: TcpStream) -> StreamOwned<ServerConnection, TcpStream> {
        let stream = crewcraft_tls::accept(tcp, self.tls.clone(), WAIT).unwrap().stream;
        stream.sock.set_read_timeout(Some(WAIT)).unwrap();
        stream.sock.set_write_timeout(Some(WAIT)).unwrap();
        stream
    }

    fn act(&self, act: &CallAct) {
        self.rooms.lock().unwrap().call_act(&self.room, HOST, self.call, act, self.now).unwrap();
    }

    fn offer(&self) -> Receiver<Result<String, RelayRefusal>> {
        let credential = self.rooms.lock().unwrap().media_credential(&self.room, BO, self.call, 2, self.now).unwrap().unwrap();
        let call = self.call;
        self.start_offer(move |relay| relay.join(call, &credential, OFFER))
    }

    /// The next message are these limits of the call. They are taken.
    fn takes(&self, control: &mut (impl Read + Write), (expected, may): (u8, &[&str])) {
        let ControlMessage::Limits { seq, call, what, people } = receive_control(control) else { panic!("expected limits") };
        assert_eq!((call, what, people), (self.call, expected, may.iter().map(|person| (*person).to_owned()).collect()));
        send_control(control, &ControlMessage::Ack { seq });
    }

    /// The next message is an offer. It is answered.
    fn answers(&self, control: &mut (impl Read + Write), offered: &Receiver<Result<String, RelayRefusal>>) {
        let ControlMessage::Join { seq, .. } = receive_control(control) else { panic!("expected an offer") };
        send_control(control, &ControlMessage::JoinAnswer { seq, answer: ANSWER.into() });
        assert_eq!(offered.recv_timeout(WAIT).unwrap(), Ok(ANSWER.into()));
    }
}

impl Drop for RelayFixture {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(task) = self.task.take() {
            let _ = task.join();
        }
    }
}

fn receive_control(stream: &mut impl Read) -> ControlMessage {
    let frame = read_frame(stream, MAX_CONTROL_MESSAGE).unwrap().unwrap();
    decode_control(frame.payload()).unwrap()
}

fn send_control(stream: &mut impl Write, message: &ControlMessage) {
    stream.write_all(&encode(&encode_control(message).unwrap()).unwrap()).unwrap();
    stream.flush().unwrap();
}

#[test]
fn the_limits_go_before_the_offers_on_every_connection() {
    let fixture = RelayFixture::new();
    // Nothing is said of a call without any.
    let offered = fixture.offer();
    let mut control = fixture.accept_tls(fixture.accept_tcp());
    fixture.answers(&mut control, &offered);

    fixture.act(&CallAct::OnlyPresenters(SPEAK));
    fixture.takes(&mut control, (SPEAK, &[HOST]));
    fixture.act(&CallAct::Present(BO.into()));
    fixture.takes(&mut control, (SPEAK, &[BO, HOST]));
    let offered = fixture.offer();
    fixture.answers(&mut control, &offered);

    // The media server was restarted, and knows nothing.
    drop(control);
    let offered = fixture.offer();
    let mut control = fixture.accept_tls(fixture.accept_tcp());
    fixture.takes(&mut control, (SPEAK, &[BO, HOST]));
    fixture.answers(&mut control, &offered);
    fixture.act(&CallAct::OnlyPresenters(0));
    fixture.takes(&mut control, (0, &[]));

    // The media server may have missed that, as when the connection broke before it.
    drop(control);
    let offered = fixture.offer();
    let mut control = fixture.accept_tls(fixture.accept_tcp());
    fixture.takes(&mut control, (0, &[]));
    fixture.answers(&mut control, &offered);
}

#[test]
fn nobody_comes_into_the_call_while_the_limits_are_not_taken() {
    let fixture = RelayFixture::new();
    fixture.act(&CallAct::OnlyPresenters(SHARE));
    let mut control = fixture.accept_tls(fixture.accept_tcp());
    assert!(matches!(receive_control(&mut control), ControlMessage::Limits { .. }));
    let offered = fixture.offer();
    // As one that does not know of limits does.
    drop(control);
    let refused = loop {
        let mut control = fixture.accept_tls(fixture.accept_tcp());
        let ControlMessage::Limits { seq, .. } = receive_control(&mut control) else { panic!("an offer without the limits") };
        // Nor after an answer to something else.
        send_control(&mut control, &ControlMessage::Ack { seq: seq + 1 });
        assert!(!matches!(read_frame(&mut control, MAX_CONTROL_MESSAGE), Ok(Some(_))), "it goes on as if they were taken");
        if let Ok(answer) = offered.try_recv() {
            break answer;
        }
    };
    assert_eq!(refused, Err(RelayRefusal::Unavailable));

    // The removals still arrive.
    fixture.rooms.lock().unwrap().call_leave(&fixture.room, BO, fixture.call, fixture.now).unwrap();
    let mut control = fixture.accept_tls(fixture.accept_tcp());
    let mut message = receive_control(&mut control);
    if matches!(message, ControlMessage::Limits { .. }) {
        control = fixture.accept_tls(fixture.accept_tcp());
        message = receive_control(&mut control);
    }
    assert!(matches!(message, ControlMessage::DropPerson { person, .. } if person == BO));
}
