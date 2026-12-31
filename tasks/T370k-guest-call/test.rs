//! T370k: a guest in the call of their meeting, over the guest entrance's own HTTPS routes. The guest here is the app's
//! call keys behind a small HTTP client, as a browser would be; the staff side is the app's call keys on the rooms. The
//! media server is a stand-in.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use crewcraft::call_crypto::{CallCrypto, Send};
use crewcraft_pki::Authority;
use crewcraft_proto::guest::{GuestCode, GuestDecision, GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_proto::media_control::{REFUSED_CALL_FULL, REFUSED_OFFER};
use crewcraft_server::device_session::RelayRefusal;
use crewcraft_server::guest_lab::{GuestLab, GuestRelay};
use crewcraft_server_core::calls::{HEARTBEAT_TIMEOUT_MS, SealedKey};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::{GuestProof, MIN_LINK_MS};
use crewcraft_server_core::room::Role;
use crewcraft_tls::{DeadlineSocket, client_config, connect};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::{ClientConfig, RootCertStore, StreamOwned};
use serde_json::{Value, json};

const NAME: &str = "localhost";
const HOST: &str = "host@example.org";
const ANA: &str = "ana.van-dijk@example.org";
const WAIT: Duration = Duration::from_secs(20);

/// Answers offers as told.
struct Relay(Mutex<Result<String, RelayRefusal>>);

impl GuestRelay for Relay {
    fn join_guest(&self, _: IpAddr, proof: &GuestProof, offer: &str) -> Result<String, RelayRefusal> {
        self.0.lock().unwrap().clone().map(|answer| format!("{answer} to {offer} of {}", proof.guest))
    }
}

struct Lab {
    stop: Arc<AtomicBool>,
    task: Option<JoinHandle<io::Result<()>>>,
    rooms: Arc<Mutex<DurableServer>>,
    relay: Arc<Relay>,
    address: SocketAddr,
    tls: Arc<ClientConfig>,
    clock: Arc<AtomicU64>,
    room: String,
    meeting: u64,
    code: GuestCode,
    folder: PathBuf,
}

/// Somebody who opened the guest link.
struct Guest {
    proof: String,
    id: u64,
}

impl Guest {
    fn me(&self) -> String {
        format!("guest:{}", self.id)
    }
}

impl Lab {
    fn start(with_media: bool) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let now = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap();
        let folder = std::env::temp_dir().join(format!("crewcraft-t370k-{}-{now}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&folder).unwrap();
        let mut rooms = DurableServer::open(&folder.join("rooms")).unwrap();
        let room = rooms.create_room(HOST, "Planning").unwrap();
        rooms.add_member(&room, HOST, ANA, Role::Member).unwrap();
        let draft = GuestMeetingDraft {
            room: room.clone(),
            start_ms: now,
            duration: 30,
            title: "Planning".into(),
            agenda: String::new(),
            host_name: "Your host".into(),
            expires_ms: now + MIN_LINK_MS,
            lobby: true,
            confirm_direct: false,
        };
        let GuestReply::Created { lobby, code } = rooms.guest_meeting_save(HOST, &GuestMeetingChange::Create(draft), now).unwrap() else {
            panic!("expected a new meeting");
        };

        let ca = Authority::create_root("Lab CA", now).unwrap();
        let cert = ca.server_certificate(NAME, now).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(ca.certificate().to_vec())).unwrap();
        let identity = (cert.chain.into_iter().map(CertificateDer::from).collect(), PrivatePkcs8KeyDer::from(cert.key_pkcs8).into());
        let relay = Arc::new(Relay(Mutex::new(Ok("answer".into()))));
        let mut listener = GuestLab::bind((Ipv4Addr::LOCALHOST, 0).into(), NAME, identity).unwrap();
        if with_media {
            listener = listener.with_media(relay.clone());
        }
        let address = listener.local_addr().unwrap();
        let (stop, rooms, clock) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(rooms)), Arc::new(AtomicU64::new(now)));
        let task = {
            let (stop, rooms, clock) = (stop.clone(), rooms.clone(), clock.clone());
            thread::spawn(move || listener.serve(&stop, rooms, move || clock.load(Ordering::Acquire)))
        };
        let (tls, meeting) = (client_config(roots, None).unwrap(), lobby.meeting);
        Self { stop, task: Some(task), rooms, relay, address, tls, clock, room, meeting, code, folder }
    }

    fn rooms(&self) -> MutexGuard<'_, DurableServer> {
        self.rooms.lock().unwrap()
    }

    fn now(&self) -> u64 {
        self.clock.load(Ordering::Acquire)
    }

    fn post(&self, route: &str, body: &Value, proof: &str) -> (u16, String) {
        post(self.address, &self.tls, route, body, proof)
    }

    /// What the guest is told now.
    fn told(&self, guest: &Guest) -> Value {
        let (status, body) = self.post("events", &json!({ "cursor": "" }), &guest.proof);
        assert_eq!(status, 200);
        assert!(!body.contains('@') && !body.contains("example"), "a guest is told no address");
        serde_json::from_str(&body).unwrap()
    }

    fn knock(&self, name: &str) -> Guest {
        let (status, body) = self.post("knock", &json!({ "code": self.code.0, "name": name }), "");
        assert_eq!(status, 201);
        let body: Value = serde_json::from_str(&body).unwrap();
        let proof = body["proof"].as_str().unwrap().to_owned();
        let id = u64::from_be_bytes(URL_SAFE_NO_PAD.decode(&proof).unwrap()[8..16].try_into().unwrap());
        Guest { proof, id }
    }

    fn decide(&self, guest: &Guest, decision: GuestDecision) {
        let (mut rooms, now) = (self.rooms(), self.now());
        let revision = rooms.guest_lobby(HOST, self.meeting, now).unwrap().revision;
        rooms.guest_lobby_decide(HOST, self.meeting, guest.id, revision, decision, now).unwrap();
    }

    fn admitted(&self, name: &str) -> Guest {
        let guest = self.knock(name);
        self.decide(&guest, GuestDecision::Admit);
        guest
    }

    fn join(&self, person: &str) -> u64 {
        self.rooms().join_meeting(person, self.meeting, self.now()).unwrap().1
    }

    /// Whether the server keeps a key of the guest, or one sealed to or by them.
    fn has_keys_of(&self, guest: &Guest) -> bool {
        let rooms = self.rooms();
        let (call, me) = (rooms.open_call(&self.room).unwrap(), guest.me());
        call.keys.contains_key(&me) || call.guests.contains_key(&me) || call.sealed.keys().any(|(to, from, _)| *to == me || *from == me)
    }

    fn staff_step(&self, person: &str, crypto: &mut CallCrypto) -> usize {
        let (mut rooms, now) = (self.rooms(), self.now());
        let call = rooms.open_call(&self.room).unwrap();
        let boxes = call.sealed.iter().filter(|((to, _, _), _)| to == person).map(|((_, from, kid), sealed)| ((from.clone(), *kid), sealed.clone()));
        let sends = crypto.step(&call.keys, &boxes.collect()).unwrap();
        let count = sends.len();
        for send in sends {
            match send {
                Send::Publish(key) => rooms.call_key(&self.room, person, crypto.call(), key, now).unwrap(),
                Send::Seal { to, kid, sealed } => {
                    rooms.call_seal(&self.room, person, crypto.call(), SealedKey { to: &to, kid, sealed }, now).unwrap();
                }
            }
        }
        count
    }

    /// What a guest's browser does with what it is told.
    fn guest_step(&self, guest: &Guest, crypto: &mut CallCrypto) -> usize {
        let told = self.told(guest);
        let bytes = |value: &Value| URL_SAFE_NO_PAD.decode(value.as_str().unwrap()).unwrap();
        let call = &told["call"];
        let mut keys: BTreeMap<String, [u8; 32]> = BTreeMap::new();
        if !call["key"].is_null() {
            keys.insert(told["me"].as_str().unwrap().to_owned(), bytes(&call["key"]).try_into().unwrap());
        }
        for person in call["people"].as_array().unwrap() {
            keys.insert(person["id"].as_str().unwrap().to_owned(), bytes(&person["key"]).try_into().unwrap());
        }
        let boxes = call["keys"].as_array().unwrap().iter();
        let boxes = boxes.map(|key| ((key["from"].as_str().unwrap().to_owned(), key["kid"].as_u64().unwrap()), bytes(&key["sealed"]))).collect();
        let sends = crypto.step(&keys, &boxes).unwrap();
        let count = sends.len();
        let mut sealed = Vec::new();
        for send in sends {
            match send {
                Send::Publish(key) => assert_eq!(self.post("key", &json!({ "key": URL_SAFE_NO_PAD.encode(key) }), &guest.proof).0, 204),
                Send::Seal { to, kid, sealed: key } => sealed.push(json!({ "to": to, "kid": kid, "sealed": URL_SAFE_NO_PAD.encode(key) })),
            }
        }
        if !sealed.is_empty() {
            assert_eq!(self.post("seal", &json!({ "keys": sealed }), &guest.proof).0, 204);
        }
        count
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(task) = self.task.take() {
            let _ = task.join();
        }
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn post(address: SocketAddr, tls: &Arc<ClientConfig>, route: &str, body: &Value, proof: &str) -> (u16, String) {
    let tcp = TcpStream::connect_timeout(&address, WAIT).unwrap();
    let stream = connect(tcp, tls.clone(), NAME.try_into().unwrap()).unwrap();
    let mut stream = StreamOwned::new(stream.conn, DeadlineSocket::new(stream.sock, Instant::now() + WAIT));
    let (host, body) = (format!("{NAME}:{}", address.port()), body.to_string());
    let proof = if proof.is_empty() { String::new() } else { format!("Authorization: Bearer {proof}\r\n") };
    let head = format!("POST /v1/guest/{route} HTTP/1.1\r\nHost: {host}\r\nOrigin: https://{host}\r\nContent-Type: application/json\r\n");
    stream.write_all(format!("{head}Content-Length: {}\r\n{proof}\r\n{body}", body.len()).as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut answer = Vec::new();
    // The end of the stream may come as an error; what counts is what was read.
    let _ = stream.read_to_end(&mut answer);
    let answer = String::from_utf8(answer).unwrap();
    let Some((head, body)) = answer.split_once("\r\n\r\n") else { return (0, answer) };
    (head.split_whitespace().nth(1).unwrap().parse().unwrap(), body.to_owned())
}

#[test]
fn a_guest_and_colleagues_get_each_others_sender_keys_and_no_address() {
    let lab = Lab::start(false);
    let call = lab.join(HOST);
    lab.join(ANA);
    let (gus, guy) = (lab.admitted("Gus"), lab.admitted("Guy"));
    let mut host = CallCrypto::new(call, HOST).unwrap();
    let mut ana = CallCrypto::new(call, ANA).unwrap();
    let mut gus_keys = CallCrypto::new(call, &gus.me()).unwrap();
    let mut guy_keys = CallCrypto::new(call, &guy.me()).unwrap();
    let mut quiet = 0;
    for _ in 0..8 {
        let sent = lab.staff_step(HOST, &mut host)
            + lab.staff_step(ANA, &mut ana)
            + lab.guest_step(&gus, &mut gus_keys)
            + lab.guest_step(&guy, &mut guy_keys);
        // The limit on a source's requests is not what is tried here.
        lab.clock.fetch_add(10_000, Ordering::AcqRel);
        quiet = if sent == 0 { quiet + 1 } else { 0 };
    }
    assert!(quiet > 0, "once everybody has everybody's key, nobody sends any more");

    let told = lab.told(&gus);
    assert_eq!(told["me"], json!(gus.me()));
    let named: BTreeMap<&str, &str> =
        told["call"]["people"].as_array().unwrap().iter().map(|one| (one["name"].as_str().unwrap(), one["id"].as_str().unwrap())).collect();
    assert_eq!(named.keys().copied().collect::<Vec<_>>(), ["Ana Van Dijk", "Guy (guest)", "Your host"]);

    // By the names each side knows the others by, each has the others' keys.
    for (id, theirs) in [(named["Your host"], &host), (named["Ana Van Dijk"], &ana), (named["Guy (guest)"], &guy_keys)] {
        assert_eq!(gus_keys.received_key(id, theirs.sending_kid()), Some(theirs.sender_key()));
    }
    for colleague in [&host, &ana, &guy_keys] {
        assert_eq!(colleague.received_key(&gus.me(), gus_keys.sending_kid()), Some(gus_keys.sender_key()));
    }

    // Gus is taken out: his keys go, and the others change theirs.
    let before = host.sending_kid();
    lab.decide(&gus, GuestDecision::Remove);
    assert!(!lab.has_keys_of(&gus));
    lab.staff_step(HOST, &mut host);
    assert!(host.sending_kid() > before);
    assert_eq!(lab.told(&gus)["call"], Value::Null);
    assert_eq!(lab.post("key", &json!({ "key": "A".repeat(43) }), &gus.proof).0, 404);
}

#[test]
fn events_wait_for_news_and_end_with_the_server() {
    let mut lab = Lab::start(false);
    lab.join(HOST);
    let guest = lab.admitted("Gus");
    let cursor = lab.told(&guest)["cursor"].clone();
    let ask = |cursor: Value| {
        let (address, tls, proof) = (lab.address, lab.tls.clone(), guest.proof.clone());
        thread::spawn(move || post(address, &tls, "events", &json!({ "cursor": cursor }), &proof))
    };
    let waiting = ask(cursor.clone());
    thread::sleep(Duration::from_millis(700));
    assert!(!waiting.is_finished(), "there is no news yet");
    let (room, call) = (lab.room.clone(), lab.rooms().open_call(&lab.room).unwrap().id);
    lab.rooms().call_key(&room, HOST, call, [7; 32], lab.now()).unwrap();
    let (status, body) = waiting.join().unwrap();
    let told: Value = serde_json::from_str(&body).unwrap();
    assert_eq!((status, told["call"]["people"].as_array().unwrap().len()), (200, 1));
    assert_ne!(told["cursor"], cursor);

    let waiting = ask(told["cursor"].clone());
    thread::sleep(Duration::from_millis(700));
    assert!(!waiting.is_finished());
    let asked = Instant::now();
    lab.stop.store(true, Ordering::Release);
    lab.task.take().unwrap().join().unwrap().unwrap();
    assert!(asked.elapsed() < Duration::from_secs(10), "a guest who waits does not keep the server from stopping");
    assert_eq!(waiting.join().unwrap().0, 0);
}

#[test]
fn a_guest_who_leaves_falls_silent_or_whose_link_closes_is_out_of_the_call() {
    let lab = Lab::start(false);
    let call = lab.join(HOST);
    let come = |guest: &Guest| {
        assert_eq!(lab.post("key", &json!({ "key": URL_SAFE_NO_PAD.encode([9; 32]) }), &guest.proof).0, 204);
        assert!(lab.has_keys_of(guest));
    };
    let guest = lab.admitted("Gus");
    come(&guest);
    assert_eq!(lab.post("leave", &json!({}), &guest.proof).0, 204);
    assert!(!lab.has_keys_of(&guest));

    let (silent, asking) = (lab.admitted("Guy"), lab.admitted("Gil"));
    come(&silent);
    come(&asking);
    for _ in 0..2 {
        lab.clock.fetch_add(HEARTBEAT_TIMEOUT_MS / 2 + 1_000, Ordering::AcqRel);
        lab.rooms().call_heartbeat(&lab.room, HOST, call, lab.now()).unwrap();
        lab.told(&asking);
    }
    assert!(!lab.has_keys_of(&silent) && lab.has_keys_of(&asking));
    // Still let in, so they can come back.
    assert_eq!(lab.told(&silent)["call"]["key"], Value::Null);
    come(&silent);

    let revision = lab.rooms().guest_lobby(HOST, lab.meeting, lab.now()).unwrap().revision;
    lab.rooms().guest_link_close(HOST, lab.meeting, revision, lab.now()).unwrap();
    assert!(!lab.has_keys_of(&silent) && !lab.has_keys_of(&asking));
    assert_eq!(lab.post("events", &json!({ "cursor": "" }), &asking.proof).0, 404);
}

#[test]
fn only_a_guest_who_was_let_in_reaches_the_call_and_never_keeps_it_open() {
    let lab = Lab::start(false);
    let guest = lab.admitted("Gus");
    let key = json!({ "key": URL_SAFE_NO_PAD.encode([9; 32]) });
    assert_eq!(lab.told(&guest)["call"], Value::Null, "nobody started the call");
    assert_eq!(lab.post("key", &key, &guest.proof).0, 404);
    let call = lab.join(HOST);

    let waiting = lab.knock("Guy");
    let told = lab.told(&waiting);
    assert_eq!((&told["state"], &told["call"]), (&json!("waiting"), &Value::Null));
    let mut wrong = URL_SAFE_NO_PAD.decode(&guest.proof).unwrap();
    wrong[47] ^= 1;
    for proof in [waiting.proof.as_str(), &URL_SAFE_NO_PAD.encode(wrong), ""] {
        assert_eq!(lab.post("key", &key, proof).0, 404);
        assert_eq!(lab.post("seal", &json!({ "keys": [] }), proof).0, 404);
    }
    let seal = |to: &str| json!({ "keys": [{ "to": to, "kid": 1, "sealed": "AAAA" }] });
    assert_eq!(lab.post("seal", &seal(HOST), &guest.proof).0, 404, "first the key, then what is sealed");
    assert_eq!(lab.post("key", &key, &guest.proof).0, 204);
    assert_eq!(lab.post("key", &json!({ "key": "AAAA" }), &guest.proof).0, 400);

    // An address is no name a guest can use: nothing is kept, and nothing is said about it.
    lab.rooms().call_key(&lab.room, HOST, call, [7; 32], lab.now()).unwrap();
    assert_eq!(lab.post("seal", &seal(HOST), &guest.proof).0, 204);
    assert!(lab.rooms().open_call(&lab.room).unwrap().sealed.is_empty());

    lab.rooms().call_leave(&lab.room, HOST, call, lab.now()).unwrap();
    assert!(lab.rooms().open_call(&lab.room).is_none(), "a call with only guests in it is over");
    assert_eq!(lab.told(&guest)["call"], Value::Null);
}

#[test]
fn an_offer_goes_to_the_media_server_and_its_answer_comes_back() {
    let lab = Lab::start(true);
    let guest = lab.admitted("Gus");
    // Longer than any other request may be.
    let offer = "o".repeat(20_000);
    let ask = || lab.post("offer", &json!({ "offer": offer }), &guest.proof);
    let (status, body) = ask();
    assert_eq!((status, serde_json::from_str(&body).ok()), (200, Some(json!({ "answer": format!("answer to {offer} of {}", guest.id) }))));
    for (refusal, status) in
        [(RelayRefusal::Refused(REFUSED_CALL_FULL), 409), (RelayRefusal::Refused(REFUSED_OFFER), 400), (RelayRefusal::Unavailable, 503)]
    {
        *lab.relay.0.lock().unwrap() = Err(refusal);
        assert_eq!(ask().0, status);
    }
    assert_eq!(lab.post("offer", &json!({ "offer": offer }), "").0, 404);

    let without = Lab::start(false);
    let guest = without.admitted("Gus");
    assert_eq!(without.post("offer", &json!({ "offer": "o" }), &guest.proof).0, 503);
}
