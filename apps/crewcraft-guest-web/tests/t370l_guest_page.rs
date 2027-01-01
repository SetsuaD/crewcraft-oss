//! T370l: the guest's page. What a visit goes through is run here against the real guest entrance, by its HTTPS routes;
//! only the browser is missing (`examples/meet_lab` has real ones). And the entrance serves the page as a browser needs it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use crewcraft_call_crypto::{CallCrypto, Send};
use crewcraft_guest_web::visit::{Ask, Do, Ending, Event, Keys, Request, Stage, Trouble, Visit};
use crewcraft_pki::Authority;
use crewcraft_proto::call_acts::CallAct;
use crewcraft_proto::guest::{GuestDecision, GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_proto::media_control::REFUSED_CALL_FULL;
use crewcraft_server::device_session::RelayRefusal;
use crewcraft_server::guest_lab::{GuestLab, GuestRelay};
use crewcraft_server_core::calls::SealedKey;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::{GuestProof, MIN_LINK_MS};
use crewcraft_tls::{DeadlineSocket, client_config, connect};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::{ClientConfig, RootCertStore, StreamOwned};

const NAME: &str = "localhost";
const HOST: &str = "host@example.org";
const WAIT: Duration = Duration::from_secs(20);

/// The media server: full until it is told otherwise.
struct Relay(AtomicBool);

impl GuestRelay for Relay {
    fn join_guest(&self, _: IpAddr, _: &GuestProof, offer: &str) -> Result<String, RelayRefusal> {
        if self.0.load(Ordering::Acquire) { Err(RelayRefusal::Refused(REFUSED_CALL_FULL)) } else { Ok(format!("answer to {offer}")) }
    }
}

struct Lab {
    stop: Arc<AtomicBool>,
    task: Option<JoinHandle<io::Result<()>>>,
    rooms: Arc<Mutex<DurableServer>>,
    full: Arc<Relay>,
    address: SocketAddr,
    tls: Arc<ClientConfig>,
    clock: Arc<AtomicU64>,
    room: String,
    meeting: u64,
    code: String,
    folder: PathBuf,
}

impl Lab {
    fn start() -> Self {
        Self::starting_in(0)
    }

    /// The meeting starts in so long.
    fn starting_in(start_ms: u64) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let now = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap();
        let folder = std::env::temp_dir().join(format!("crewcraft-t370l-{}-{now}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let app = folder.join("page/app");
        fs::create_dir_all(&app).unwrap();
        fs::write(folder.join("page/index.html"), include_str!("../page/index.html")).unwrap();
        fs::write(app.join("app.js.gz"), "program").unwrap();
        fs::write(app.join("app_bg.wasm.gz"), "machine").unwrap();
        let mut rooms = DurableServer::open(&folder.join("rooms")).unwrap();
        let room = rooms.create_room(HOST, "Planning").unwrap();
        let draft = GuestMeetingDraft {
            room: room.clone(),
            start_ms: now + start_ms,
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
        let full = Arc::new(Relay(AtomicBool::new(false)));
        let listener = GuestLab::bind((Ipv4Addr::LOCALHOST, 0).into(), NAME, identity).unwrap();
        let listener = listener.with_media(full.clone()).with_page(&folder.join("page")).unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, rooms, clock) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(rooms)), Arc::new(AtomicU64::new(now)));
        let task = {
            let (stop, rooms, clock) = (stop.clone(), rooms.clone(), clock.clone());
            thread::spawn(move || listener.serve(&stop, rooms, move || clock.load(Ordering::Acquire)))
        };
        let tls = client_config(roots, None).unwrap();
        Self { stop, task: Some(task), rooms, full, address, tls, clock, room, meeting: lobby.meeting, code: code.0.clone(), folder }
    }

    fn rooms(&self) -> MutexGuard<'_, DurableServer> {
        self.rooms.lock().unwrap()
    }

    fn now(&self) -> u64 {
        self.clock.load(Ordering::Acquire)
    }

    fn ask(&self, head: &str, body: &str) -> (u16, String, String) {
        // The limit on a source's requests is not what is tried here.
        self.clock.fetch_add(3_000, Ordering::AcqRel);
        exchange(self.address, &self.tls, head, body)
    }

    /// Decide about the guest who came last.
    fn decide(&self, decision: GuestDecision) {
        let (mut rooms, now) = (self.rooms(), self.now());
        let lobby = rooms.guest_lobby(HOST, self.meeting, now).unwrap();
        let guest = lobby.entries.last().unwrap().guest;
        rooms.guest_lobby_decide(HOST, self.meeting, guest, lobby.revision, decision, now).unwrap();
    }

    fn start_call(&self) -> CallCrypto {
        CallCrypto::new(self.rooms().join_meeting(HOST, self.meeting, self.now()).unwrap().1, HOST).unwrap()
    }

    fn host_step(&self, crypto: &mut CallCrypto) {
        let (mut rooms, now) = (self.rooms(), self.now());
        let call = rooms.open_call(&self.room).unwrap();
        let boxes = call.sealed.iter().filter(|((to, _, _), _)| to == HOST).map(|((_, from, kid), sealed)| ((from.clone(), *kid), sealed.clone()));
        for send in crypto.step(&call.keys, &boxes.collect()).unwrap() {
            match send {
                Send::Publish(key) => rooms.call_key(&self.room, HOST, crypto.call(), key, now).unwrap(),
                Send::Seal { to, kid, sealed } => rooms.call_seal(&self.room, HOST, crypto.call(), SealedKey { to: &to, kid, sealed }, now).unwrap(),
            }
        }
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

/// The status, the head and the body of the answer; 0 when there was none.
fn exchange(address: SocketAddr, tls: &Arc<ClientConfig>, head: &str, body: &str) -> (u16, String, String) {
    let tcp = TcpStream::connect_timeout(&address, WAIT).unwrap();
    let stream = connect(tcp, tls.clone(), NAME.try_into().unwrap()).unwrap();
    let mut stream = StreamOwned::new(stream.conn, DeadlineSocket::new(stream.sock, Instant::now() + WAIT));
    let head = format!("{head}Host: {NAME}:{}\r\nContent-Length: {}\r\n\r\n", address.port(), body.len());
    stream.write_all(format!("{head}{body}").as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    let answer = String::from_utf8(answer).unwrap();
    let Some((head, body)) = answer.split_once("\r\n\r\n") else { return (0, String::new(), answer) };
    (head.split_whitespace().nth(1).unwrap().parse().unwrap(), head.to_owned(), body.to_owned())
}

/// What a browser does for a visit, without the media.
struct Page<'a> {
    lab: &'a Lab,
    visit: Visit,
    todo: VecDeque<Do>,
    /// The request for news, which the entrance holds until there are some, or whether the meeting is open by now.
    news: Option<Request>,
    offers: u32,
    accepted: Vec<String>,
    keys: Keys,
}

impl<'a> Page<'a> {
    fn open(lab: &'a Lab, text: &str) -> Self {
        let mut page =
            Self { lab, visit: Visit::default(), todo: VecDeque::new(), news: None, offers: 0, accepted: Vec::new(), keys: Keys::default() };
        page.on(Event::Code(text.to_owned()));
        page
    }

    fn sent(&self, request: &Request) -> (u16, String) {
        let proof = if request.proof.is_empty() { String::new() } else { format!("Authorization: Bearer {}\r\n", request.proof) };
        let origin = format!("https://{NAME}:{}", self.lab.address.port());
        let head = format!("POST {} HTTP/1.1\r\nOrigin: {origin}\r\nContent-Type: application/json\r\n{proof}", request.route());
        let (status, _, body) = self.lab.ask(&head, &request.body);
        (status, body)
    }

    /// Everything that comes of `event`, up to the next wait for news.
    fn on(&mut self, event: Event) {
        self.todo.extend(self.visit.on(event));
        while let Some(next) = self.todo.pop_front() {
            let event = match next {
                Do::Send(request) if request.ask == Ask::Events || request.ask == Ask::Lookup && request.after_ms > 0 => {
                    self.news = Some(request);
                    continue;
                }
                Do::Send(request) => {
                    let (status, body) = self.sent(&request);
                    Event::Answered { request, status, body }
                }
                Do::Connect(_) => {
                    self.offers += 1;
                    Event::Offer(format!("offer {}", self.offers))
                }
                Do::Accept(answer) => {
                    self.accepted.push(answer);
                    Event::Connected
                }
                Do::Use(keys) => {
                    self.keys = keys;
                    continue;
                }
                Do::Disconnect => {
                    self.accepted.clear();
                    continue;
                }
            };
            self.todo.extend(self.visit.on(event));
        }
    }

    /// Hear the news, of which there have to be some.
    fn news(&mut self) {
        let request = self.news.take().unwrap();
        let (status, body) = self.sent(&request);
        self.on(Event::Answered { request, status, body });
    }

    fn state(&self) -> (Stage, Option<Trouble>) {
        (self.visit.stage(), self.visit.trouble())
    }
}

#[test]
fn a_guest_comes_from_the_link_into_the_call_and_out_again() {
    let lab = Lab::start();
    let mut page = Page::open(&lab, &format!("https://meet.example.org/guest/#{}", lab.code));
    assert_eq!(page.state(), (Stage::Door, None));
    let meeting = page.visit.meeting().unwrap();
    assert_eq!((meeting.title.as_str(), meeting.host_name.as_str()), ("Planning", "Your host"));

    page.on(Event::Knock("  ".into()));
    assert_eq!(page.state(), (Stage::Door, Some(Trouble::BadName)), "they can try again");
    page.on(Event::Knock("Gus".into()));
    page.news();
    assert_eq!(page.state(), (Stage::Waiting, None));
    lab.decide(GuestDecision::Admit);
    page.news();
    assert_eq!(page.state(), (Stage::Early, None));

    // The call starts, and both have each other's sender keys, by the names each knows the other by.
    let mut host = lab.start_call();
    for _ in 0..4 {
        lab.host_step(&mut host);
        if page.keys.others.is_empty() {
            page.news();
        }
    }
    assert_eq!((page.state(), page.visit.connected()), ((Stage::Call, None), true));
    assert_eq!(page.accepted, ["answer to offer 1"]);
    let names: Vec<&str> = page.visit.people().iter().map(|person| person.name.as_str()).collect();
    assert_eq!(names, ["Your host"]);
    let theirs = &page.keys.others[&page.visit.people()[0].id];
    assert_eq!(theirs, &BTreeMap::from([(host.sending_kid(), URL_SAFE_NO_PAD.encode(host.sender_key()))]));
    let (kid, mine) = page.keys.mine.clone().unwrap();
    let guest = host.received().into_keys().next().unwrap();
    assert_eq!(host.received_key(&guest, kid).map(|key| URL_SAFE_NO_PAD.encode(key)), Some(mine));

    // The host splits the call (task T652).
    for (group, apart) in [(2, true), (0, false)] {
        let places = (group != 0).then(|| (guest.clone(), group)).into_iter().collect();
        lab.rooms().call_act(&lab.room, HOST, host.call(), &CallAct::Split { minutes: 0, places }, lab.now()).unwrap();
        page.news();
        assert_eq!((page.visit.group(), page.visit.people()[0].apart), (group, apart));
    }

    // The connection is lost, and there is another. An answer to the offer before is of no use to it.
    page.on(Event::Lost);
    assert_eq!((page.accepted.len(), page.visit.connected()), (2, true));
    let [Do::Send(old)] = &page.visit.on(Event::Offer("old".into()))[..] else { panic!("an offer is sent") };
    let old = old.clone();
    assert!(matches!(page.visit.on(Event::Lost)[..], [Do::Connect(1..)]), "a while later");
    assert_eq!(page.visit.on(Event::Answered { request: old, status: 200, body: r#"{"answer":"old"}"#.into() }), []);

    page.on(Event::Leave);
    assert_eq!(page.state(), (Stage::Over(Ending::Left), None));
    assert_eq!((&page.keys, page.accepted.len()), (&Keys::default(), 0), "nothing of the call is kept");
    assert!(lab.rooms().open_call(&lab.room).unwrap().guests.is_empty(), "the others see that they left");
}

/// Task T370s.
#[test]
fn who_comes_too_early_is_told_when_and_comes_in_then() {
    let lab = Lab::starting_in(60 * 60_000);
    let mut page = Page::open(&lab, &lab.code);
    assert_eq!(page.state(), (Stage::Soon, None));
    let opens = |page: &Page<'_>| page.visit.meeting().unwrap().opens;
    assert!((lab.now()..lab.now() + 60 * 60_000).contains(&opens(&page).unwrap().at_ms), "before it starts");
    let first = page.news.as_ref().unwrap().after_ms;
    page.news();
    assert_eq!(page.state(), (Stage::Soon, None));

    // Each request takes some time off as well.
    lab.clock.fetch_add(44 * 60_000 + 45_000, Ordering::AcqRel);
    page.news();
    let last = page.news.as_ref().unwrap().after_ms;
    let there = lab.now() + u64::from(last);
    assert!(
        page.state().0 == Stage::Soon && last < first && there < opens(&page).unwrap().at_ms + 1_500,
        "it is there when the meeting opens: {last}"
    );
    lab.clock.fetch_add(u64::from(last), Ordering::AcqRel);
    page.news();
    assert_eq!((page.state(), opens(&page), page.news.is_none()), ((Stage::Door, None), None, true));
}

#[test]
fn what_stands_in_the_way_is_said_and_only_a_question_to_be_let_in_is_not_repeated() {
    let lab = Lab::start();
    assert_eq!(Page::open(&lab, "").state(), (Stage::NoCode, None), "nobody typed anything yet");
    assert_eq!(Page::open(&lab, "ABCD").state(), (Stage::NoCode, Some(Trouble::BadCode)));
    assert_eq!(Page::open(&lab, &"A".repeat(24)).state(), (Stage::NoCode, Some(Trouble::BadCode)));
    let typed = lab.code.to_lowercase();
    let spaced = typed.chars().enumerate().flat_map(|(at, letter)| (at % 4 == 0).then_some(' ').into_iter().chain([letter]));
    let mut page = Page::open(&lab, &spaced.collect::<String>());
    assert_eq!(page.state(), (Stage::Door, None), "a code read out and typed");

    // Nobody knows whether the server heard it.
    let [Do::Send(knock)] = &page.visit.on(Event::Knock("Gus".into()))[..] else { panic!("they knock") };
    let knock = knock.clone();
    assert_eq!(page.visit.on(Event::Answered { request: knock, status: 0, body: String::new() }), []);
    assert_eq!(page.state(), (Stage::Door, Some(Trouble::Unclear)));
    page.on(Event::Knock("Gus".into()));
    page.news();

    // Anything else is asked again, later each time.
    let mut request = page.news.take().unwrap();
    let mut waits = Vec::new();
    for _ in 0..3 {
        let [Do::Send(again)] = &page.visit.on(Event::Answered { request, status: 0, body: String::new() })[..] else { panic!("asked again") };
        request = again.clone();
        waits.push(request.after_ms);
    }
    assert_eq!(page.state(), (Stage::Waiting, Some(Trouble::Offline)));
    assert!(waits[0] < waits[1] && waits[1] < waits[2]);
    page.news = Some(request);
    let asked = Instant::now();
    page.news();
    assert_eq!(page.state(), (Stage::Waiting, None), "the server is there again");
    assert!(asked.elapsed() < Duration::from_secs(10), "and says so without waiting for news");
    lab.decide(GuestDecision::Admit);
    page.news();
    assert_eq!(page.state(), (Stage::Early, None), "it goes on where it was");

    lab.start_call();
    lab.full.0.store(true, Ordering::Release);
    let request = page.news.take().unwrap();
    let (status, body) = page.sent(&request);
    let next = page.visit.on(Event::Answered { request, status, body });
    assert!(next.contains(&Do::Connect(0)));
    let [Do::Send(offer)] = &page.visit.on(Event::Offer("offer".into()))[..] else { panic!("an offer is sent") };
    let (status, body) = page.sent(offer);
    let [Do::Send(again)] = &page.visit.on(Event::Answered { request: offer.clone(), status, body })[..] else { panic!("asked again") };
    assert_eq!((status, again.ask, page.state()), (409, Ask::Offer, (Stage::Call, Some(Trouble::Full))));
}

#[test]
fn a_guest_is_told_how_it_ended() {
    let lab = Lab::start();
    let come = || {
        let mut page = Page::open(&lab, &lab.code);
        page.on(Event::Knock("Gus".into()));
        page.news();
        page
    };
    let mut page = come();
    lab.decide(GuestDecision::Decline);
    page.news();
    assert_eq!((page.visit.stage(), page.news.is_none()), (Stage::Over(Ending::Declined), true));

    let mut page = come();
    lab.decide(GuestDecision::Admit);
    page.news();
    let call = lab.start_call().call();
    page.news();
    assert_eq!(page.visit.stage(), Stage::Call);
    let now = lab.now();
    lab.rooms().call_leave(&lab.room, HOST, call, now).unwrap();
    while page.visit.stage() == Stage::Call {
        page.news();
    }
    assert_eq!((page.visit.stage(), page.visit.had_call(), page.accepted.len()), (Stage::Early, true, 0), "the call is over, the meeting is not");
    lab.decide(GuestDecision::Remove);
    page.news();
    assert_eq!(page.visit.stage(), Stage::Over(Ending::Removed));
}

#[test]
fn the_entrance_serves_the_page_and_what_it_loads() {
    let lab = Lab::start();
    let get = |path: &str, cookie: &str| lab.ask(&format!("GET {path} HTTP/1.1\r\n{cookie}"), "");
    let (status, head, page) = get("/guest/", "");
    assert_eq!(status, 200);
    assert!(head.contains("no-store") && head.contains("script-src 'self' 'wasm-unsafe-eval';"));
    assert!(!page.contains("data-theme=\""), "without a choice the colors are the device's");
    assert!(get("/guest/", "Cookie: other=1; theme=dark\r\n").2.contains("<html data-theme=\"dark\""));
    assert!(!get("/guest/", "Cookie: theme=\"><script>\r\n").2.contains("<script>"));

    let program = page.split('"').find(|part| part.ends_with("/app.js")).unwrap();
    let (status, head, body) = get(&format!("/guest/{program}"), "");
    assert_eq!((status, body.as_str()), (200, "program"));
    for wanted in ["Content-Encoding: gzip", "Content-Type: text/javascript", "immutable", "worker-src 'self'"] {
        assert!(head.contains(wanted), "{wanted}");
    }
    let machine = get(&format!("/guest/{}", program.replace("app.js", "app_bg.wasm")), "");
    assert!(machine.1.contains("Content-Type: application/wasm"));
    for other in ["/guest/app/app.js", "/guest/../index.html", "/guest/index.html"] {
        assert_eq!(get(other, "").0, 404, "{other}");
    }
}

/// The program finds the parts of the page by their ids, and says nothing when one is missing.
#[test]
fn the_page_has_every_part_that_the_program_looks_for() {
    let (page, program) = (include_str!("../page/index.html"), include_str!("../src/page.rs"));
    let ids: Vec<&str> = page.split(" id=\"").skip(1).filter_map(|rest| rest.split('"').next()).collect();
    let mut looked_for = 0;
    for call in ["parts.text(\"", "parts.show(\"", "parts.enable(\"", "parts.value(\"", "Element>(\"", "            (\""] {
        for id in program.split(call).skip(1).filter_map(|rest| rest.split('"').next()) {
            if id.contains(' ') {
                continue;
            }
            looked_for += 1;
            assert!(ids.contains(&id), "{id}");
        }
    }
    assert!(looked_for > 40, "{looked_for}");
}
