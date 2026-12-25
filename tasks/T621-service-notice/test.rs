//! T621: a service posts a notice for one person, in a room of that person's own. Against the real server program,
//! serving: the first notice makes the room, later ones find it, asking again posts nothing new, and only someone with
//! an account they can use gets one; all of it holds after a restart. Against the room store: the room is the
//! person's, who can take the service out or leave; a service has its own rooms, a bounded number of them; and a
//! notice that is refused makes no room. In process: a person's connection cannot send one. Unix (the commands reach
//! a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli::{self, Posted, ServiceError};
use crewcraft_proto::frame;
use crewcraft_proto::handshake::{Hello, ServerSide, encode_hello};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::request::{Request, Response, decode_response, encode_request};
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::account_store::{Activation, FirstDevice};
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_BAD_NAME, E_CONFLICT, E_NO_SUCH_PERSON, E_NOT_ALLOWED};
use crewcraft_server_core::durable::{DurableError, DurableServer};
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_service::{EventKind, ServiceError as RoomServiceError};
use crewcraft_server_core::server::{POST_BURST, ServerError};
use crewcraft_server_core::service_notice::{MAX_NOTICE_ROOMS, Notice, NoticeError};
use crewcraft_server_core::service_post::ServicePostError;
use crewcraft_server_core::session::Session;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const BILLING: &str = "service:billing";
const ROOM: &str = "After Action";
const WAIT: Duration = Duration::from_secs(10);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc621{name}{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Run the server binary with no terminal, as a script does, and check that it succeeded.
fn server(args: &[&str]) {
    let output = Command::new(env!("CARGO_BIN_EXE_crewcraft-server")).args(args).stdin(Stdio::null()).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

/// `serve`, running until it is dropped. Every change is on disk before it is answered, so nothing is lost by that.
struct Serving(Child);

impl Serving {
    fn start(data: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_crewcraft-server"))
            .arg("serve")
            .arg(data)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut first = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut first).unwrap();
        let serving = Self(child);
        assert!(first.starts_with("CrewCraft listening on"), "{first}");
        serving
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// An installation where Ana and Bo have a device each and Cy is invited and has none.
fn install(dir: &Path) -> PathBuf {
    let data = dir.join("data");
    // A port that was free a moment ago: the recorded listen address cannot be port zero.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen: format!("127.0.0.1:{port}").parse().unwrap() };
    let now = wall_ms();
    let (mut installation, _) = server_install::create(&data, &config, now).unwrap();
    for (n, email) in [(1, ANA), (2, BO), (3, CY)] {
        installation.accounts.issue_invite(Invite { email: email.to_owned(), bootstrap_pub: [n; 32], expires_ms: now + 600_000 }, now).unwrap();
        if email == CY {
            continue;
        }
        // Stand-ins for a certificate and its key: these people's devices never connect.
        let activation = Activation {
            bootstrap_pub: [n; 32],
            device_name: "laptop",
            certificate: &[0x30, 0x82, n, n],
            spki_sha256: [100 + n; 32],
            counter: 1,
            first_device: Some(FirstDevice { password_phc: None, totp_secret: b"synthetic-test-totp!" }),
            expected_device_id: None,
        };
        installation.accounts.activate(activation, now).unwrap();
    }
    data
}

/// A room's name, its members and the texts posted in it.
type Room = (String, Vec<(String, Role)>, Vec<String>);

/// The rooms `person` is in, by name.
fn rooms_of(rooms: &DurableServer, person: &str) -> Vec<Room> {
    let mut found: Vec<_> = rooms
        .server()
        .rooms_of(person)
        .into_iter()
        .map(|info| {
            let room = rooms.server().room(&info.slug).unwrap();
            let Since::Events(events) = room.sync(person, 0).unwrap() else { panic!("the room's log has a gap") };
            let texts = events.into_iter().filter(|(_, event)| event.kind == EventKind::Posted).map(|(_, event)| event.html).collect();
            (info.name, room.members(), texts)
        })
        .collect();
    found.sort();
    found
}

fn own_room(person: &str) -> Vec<(String, Role)> {
    vec![(person.to_owned(), Role::Owner), (BILLING.to_owned(), Role::Member)]
}

#[test]
fn a_person_with_an_account_gets_a_services_notices_in_one_room_of_their_own() {
    let scratch = Scratch::new("a");
    let data = install(&scratch.0);
    let (invitation, store) = (scratch.0.join("invitation"), scratch.0.join("store"));
    server(&["service", data.to_str().unwrap(), "billing", "--invitation-file", invitation.to_str().unwrap()]);
    let notify = |person: &str, room: &str, key: &str, text: &str| service_cli::notify(&store, person, room, key, text, WAIT);

    let serving = Serving::start(&data);
    service_cli::enroll(&service_cli::read_invitation(&mut File::open(&invitation).unwrap()).unwrap(), &store, "host-1", WAIT).unwrap();
    // Nobody made a room for Ana or put the service in one.
    let first = notify(ANA, ROOM, "ticket-1", "one").unwrap();
    assert!(!first.found);
    let second = notify(ANA, "  After   Action ", "ticket-2", "two").unwrap();
    assert!(!second.found && second.cursor > first.cursor);
    assert_eq!(notify(ANA, ROOM, "ticket-1", "one"), Ok(Posted { cursor: first.cursor, found: true }));
    assert_eq!(notify(ANA, ROOM, "ticket-1", "other"), Err(ServiceError::NotPosted(E_CONFLICT)));
    // Another person's notices are theirs, the same key included.
    assert!(!notify(BO, ROOM, "ticket-1", "for bo").unwrap().found);
    // Invited and never enrolled, unknown, no person at all, and the service itself.
    for nobody in [CY, "stranger@example.org", "ana", BILLING] {
        assert_eq!(notify(nobody, ROOM, "ticket-1", "one"), Err(ServiceError::NotPosted(E_NO_SUCH_PERSON)), "{nobody}");
    }
    assert_eq!(notify(ANA, "two\nlines", "ticket-3", "three"), Err(ServiceError::NotPosted(E_BAD_NAME)));
    drop(serving);

    let (mut installation, _) = server_install::open(&data, wall_ms()).unwrap();
    let ana = rooms_of(&installation.rooms, ANA);
    assert_eq!(ana.iter().map(|(name, members, _)| (name.as_str(), members.clone())).collect::<Vec<_>>(), [(ROOM, own_room(ANA))]);
    assert_eq!(ana[0].2.len(), 2);
    let bo = rooms_of(&installation.rooms, BO);
    assert_eq!((bo.len(), &bo[0].1, bo[0].2.len()), (1, &own_room(BO), 1));
    // Bo's only device is revoked, so nobody would read what is posted for him.
    let device = installation.accounts.devices_of(BO)[0].id;
    assert!(installation.accounts.revoke_device(BO, device).unwrap());
    drop(installation);

    let _serving = Serving::start(&data);
    assert_eq!(notify(ANA, ROOM, "ticket-1", "one"), Ok(Posted { cursor: first.cursor, found: true }));
    assert!(notify(ANA, ROOM, "ticket-4", "four").unwrap().cursor > second.cursor);
    assert_eq!(notify(BO, ROOM, "ticket-5", "five"), Err(ServiceError::NotPosted(E_NO_SUCH_PERSON)));
    // What was posted for him before is still found: a retry is not told it failed.
    assert!(notify(BO, ROOM, "ticket-1", "for bo").unwrap().found);
}

/// Everyone whose address ends in `example.org`.
struct Everyone;

impl People for Everyone {
    fn includes(&self, email: &str) -> bool {
        email.ends_with("@example.org")
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

fn notice<'a>(person: &'a str, room_name: &'a str, key: &'a str, text: &'a str) -> Notice<'a> {
    Notice { person, room_name, key, text }
}

/// The short name of the only room `person` and `other` are both in.
fn shared(rooms: &DurableServer, person: &str, other: &str) -> String {
    let all = rooms.server().rooms_of(person);
    let mut with = all.into_iter().filter(|info| rooms.server().room(&info.slug).unwrap().role(other).is_some());
    let only = with.next().unwrap().slug;
    assert!(with.next().is_none());
    only
}

#[test]
fn the_room_is_the_persons_to_share_to_leave_and_to_close_to_the_service() {
    let scratch = Scratch::new("b");
    let journal = scratch.0.join("journal");
    let mut rooms = DurableServer::open(&journal).unwrap();
    let first = rooms.service_notify(BILLING, notice(ANA, ROOM, "k1", "one"), &Everyone, 0).unwrap();
    let room = shared(&rooms, ANA, BILLING);

    // Ana shares it, and hands it over and leaves. What is meant for her does not go to Bo.
    rooms.add_member(&room, ANA, BO, Role::Owner).unwrap();
    rooms.service_notify(BILLING, notice(ANA, ROOM, "k2", "two"), &Everyone, 0).unwrap();
    rooms.remove_member(&room, ANA, ANA).unwrap();
    let head = rooms.server().room(&room).unwrap().head();
    assert!(!rooms.service_notify(BILLING, notice(ANA, ROOM, "k3", "three"), &Everyone, 0).unwrap().found);
    assert_eq!(rooms.server().room(&room).unwrap().head(), head);
    let next = shared(&rooms, ANA, BILLING);
    assert_ne!(next, room);
    assert_eq!(rooms.server().room(&next).unwrap().members(), own_room(ANA));

    // Ana takes the service out: nothing more is posted, there or in another room.
    rooms.remove_member(&next, ANA, BILLING).unwrap();
    let head = rooms.server().room(&next).unwrap().head();
    let refused = |rooms: &mut DurableServer| {
        assert_eq!(rooms.service_notify(BILLING, notice(ANA, ROOM, "k4", "four"), &Everyone, 0), Err(NoticeError::TakenOut));
        assert_eq!((rooms.server().room(&next).unwrap().head(), rooms.server().rooms_of(ANA).len()), (head, 1));
        // A key used in the room before that one still finds its message.
        let again = rooms.service_notify(BILLING, notice(ANA, ROOM, "k1", "one"), &Everyone, 0).unwrap();
        assert!(again.found && again.cursor == first.cursor);
    };
    refused(&mut rooms);
    drop(rooms);
    let mut rooms = DurableServer::open(&journal).unwrap();
    refused(&mut rooms);
    // And lets it in again.
    rooms.add_member(&next, ANA, BILLING, Role::Member).unwrap();
    assert!(!rooms.service_notify(BILLING, notice(ANA, ROOM, "k4", "four"), &Everyone, 0).unwrap().found);
    assert_eq!(rooms.server().rooms_of(ANA).len(), 1);
}

#[test]
fn a_service_has_its_own_rooms_a_bounded_number_and_a_refused_notice_makes_none() {
    let scratch = Scratch::new("c");
    let mut rooms = DurableServer::open(&scratch.0.join("journal")).unwrap();
    let ask = |rooms: &mut DurableServer, service: &str, room: &str, key: &str, text: &str, now_ms: u64| {
        rooms.service_notify(service, notice(ANA, room, key, text), &Everyone, now_ms)
    };
    let server_refused = |error: ServerError| Err(NoticeError::Post(ServicePostError::Durable(DurableError::Server(error))));
    let none = |rooms: &DurableServer| rooms.server().rooms_of(ANA).is_empty();

    assert_eq!(ask(&mut rooms, BILLING, ROOM, "k", " ", 0), server_refused(ServerError::Service(RoomServiceError::EmptyText)));
    assert_eq!(ask(&mut rooms, BILLING, ROOM, "a key", "text", 0), Err(NoticeError::Post(ServicePostError::BadKey)));
    assert!(none(&rooms));
    // Out of posts, all in one moment.
    let busy = rooms.create_room(BO, "Busy").unwrap();
    rooms.add_member(&busy, BO, BILLING, Role::Member).unwrap();
    for _ in 0..POST_BURST {
        rooms.post(&busy, BILLING, "one of many", 0).unwrap();
    }
    assert_eq!(ask(&mut rooms, BILLING, ROOM, "k", "text", 0), server_refused(ServerError::RateLimited));
    assert!(none(&rooms));

    // Two services that use one name are not in each other's room, and their keys are their own.
    let later = 60_000;
    assert!(!ask(&mut rooms, BILLING, ROOM, "k", "text", later).unwrap().found);
    assert!(!ask(&mut rooms, "service:ledger", ROOM, "k", "text", later).unwrap().found);
    let (ours, theirs) = (shared(&rooms, ANA, BILLING), shared(&rooms, ANA, "service:ledger"));
    assert_ne!(ours, theirs);
    // A room of Ana's own making with that name is another one, and gets no notices.
    let own = rooms.create_room(ANA, ROOM).unwrap();
    let head = rooms.server().room(&own).unwrap().head();
    ask(&mut rooms, BILLING, ROOM, "k2", "text", later).unwrap();
    assert_eq!(rooms.server().room(&own).unwrap().head(), head);

    let count = rooms.server().rooms_of(ANA).len();
    for n in 1..MAX_NOTICE_ROOMS {
        ask(&mut rooms, BILLING, &format!("Day {n}"), "k", "text", later).unwrap();
    }
    assert_eq!(ask(&mut rooms, BILLING, "One more", "k", "text", later), Err(NoticeError::TooManyRooms));
    assert_eq!(rooms.server().rooms_of(ANA).len(), count + MAX_NOTICE_ROOMS - 1);
    // The rooms there are still work, and so does another person's.
    assert!(!ask(&mut rooms, BILLING, "Day 1", "k3", "text", later).unwrap().found);
    assert!(!rooms.service_notify(BILLING, notice(BO, "One more", "k", "text"), &Everyone, later).unwrap().found);
}

#[test]
fn a_persons_connection_cannot_send_a_notice() {
    let scratch = Scratch::new("d");
    let mut rooms = DurableServer::open(&scratch.0.join("journal")).unwrap();
    let side = ServerSide { min_version: 1, max_version: 1, features: u32::MAX, name: "test".to_owned() };
    let hello = Hello { min_version: 1, max_version: 1, features: u32::MAX, client: "test".to_owned() };
    let mut person = Session::new(BO, side);
    person.receive_durable_with(&mut rooms, &Everyone, &frame::encode(&encode_hello(&hello).unwrap()).unwrap(), 0).unwrap();
    let request = Request::ServiceNotify { person: ANA.to_owned(), room_name: ROOM.to_owned(), key: "k".to_owned(), text: "text".to_owned() };
    let asked = frame::encode(&encode_request(1, &request).unwrap()).unwrap();
    let answer = person.receive_durable_with(&mut rooms, &Everyone, &asked, 0).unwrap();
    let answer = frame::read_frame(&mut &answer[..], frame::MAX_FRAME).unwrap().unwrap();
    assert_eq!(decode_response(answer.payload()).unwrap(), (1, Response::Error { code: E_NOT_ALLOWED, detail: String::new() }));
    assert!(rooms.server().rooms_of(ANA).is_empty() && rooms.server().rooms_of(BO).is_empty());
}
