//! T494: a service makes sure there is a room for a record in another system. Against the real server program, serving:
//! the room is made once, asking again finds it and puts in whoever is newly named, those who cannot be in it are said,
//! and all of it holds after a restart. Against the room store: the room is its people's, who can leave it, take someone
//! or the service out and rename it; a record belongs to one service; and the bounds. In process: a person's connection
//! cannot ask for one. Unix (the commands reach a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli::{self, ServiceError};
use crewcraft_enroll::place_link::PlaceLink;
use crewcraft_proto::frame;
use crewcraft_proto::handshake::{Hello, ServerSide, encode_hello};
use crewcraft_proto::linked_room::LinkedRoom;
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::request::{Request, Response, decode_response, encode_request};
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::account_store::{Activation, FirstDevice};
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_BAD_KEY, E_BAD_NAME, E_NO_SUCH_PERSON, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::linked_room::{LinkedError, MAX_LINKED_ROOMS_A_DAY, Wanted};
use crewcraft_server_core::members::{Asked, MAX_ROOM_MEMBERS};
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_service::EventKind;
use crewcraft_server_core::session::Session;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const TICKETS: &str = "service:tickets";
const ROOM: &str = "Ticket 118: no heat";
const RECORD: &str = "ticket-118";
const WAIT: Duration = Duration::from_secs(10);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc494{name}{}", std::process::id()));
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
    // The recorded listen address cannot be port zero.
    let port = port::free_port();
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

fn named(people: &[&str]) -> Vec<String> {
    people.iter().map(|person| (*person).to_owned()).collect()
}

fn members(rooms: &DurableServer, room: &str) -> Vec<(String, Role)> {
    rooms.server().room(room).unwrap().members()
}

fn with_service(people: &[(&str, Role)]) -> Vec<(String, Role)> {
    let mut all: Vec<_> = people.iter().map(|(person, role)| ((*person).to_owned(), *role)).collect();
    all.push((TICKETS.to_owned(), Role::Admin));
    all
}

#[test]
fn a_record_has_one_room_with_everyone_named_who_can_be_in_it() {
    let scratch = Scratch::new("a");
    let data = install(&scratch.0);
    let (invitation, store) = (scratch.0.join("invitation"), scratch.0.join("store"));
    server(&["service", data.to_str().unwrap(), "tickets", "--invitation-file", invitation.to_str().unwrap()]);
    let ask =
        |record: &str, name: &str, people: &[&str]| service_cli::room_keeping(&store, record, name, &named(people), WAIT).map(|(linked, _)| linked);

    let serving = Serving::start(&data);
    service_cli::enroll(&service_cli::read_invitation(&mut File::open(&invitation).unwrap()).unwrap(), &store, "host-1", WAIT).unwrap();
    // Nothing is made for a record nobody could own a room of, or for a name or a record that cannot be one.
    assert_eq!(ask(RECORD, ROOM, &[CY, "stranger@example.org", TICKETS]), Err(ServiceError::NoRoom(E_NO_SUCH_PERSON)));
    assert_eq!(ask(RECORD, ROOM, &[]), Err(ServiceError::NoRoom(E_NO_SUCH_PERSON)));
    assert_eq!(ask(RECORD, "two\nlines", &[ANA]), Err(ServiceError::NoRoom(E_BAD_NAME)));
    assert_eq!(ask("ticket 118", ROOM, &[ANA]), Err(ServiceError::NoRoom(E_BAD_KEY)));

    // Cy is invited and has no account yet: the room is made, and the answer says who is not in it.
    let made = ask(RECORD, "  Ticket 118:  no heat ", &[CY, ANA, ANA]).unwrap();
    assert_eq!((made.found, &made.absent), (false, &named(&[CY])));
    assert_eq!(service_cli::room_lines(&made), format!("{} made\nabsent {CY}\n", made.room));
    // A program points at the room, or at a message in it (T498).
    let place = |message| PlaceLink::parse(&service_cli::link(&store, &made.room, message).unwrap()).unwrap();
    assert_eq!((place(None).room(), place(Some(3)).message()), (made.room.as_str(), Some(3)));
    assert!(place(None).is_on(service_cli::read_invitation(&mut File::open(&invitation).unwrap()).unwrap().server().as_str()));
    assert!(service_cli::link(&store, "", None).is_err());
    let found = |absent: &[&str]| Ok(LinkedRoom { room: made.room.clone(), found: true, absent: named(absent) });
    // Bo is named later, with another name for the room.
    assert_eq!(ask(RECORD, "Another name", &[BO, CY]), found(&[CY]));
    assert_eq!(ask(RECORD, ROOM, &[ANA, BO]), found(&[]));
    // The room is one the service posts in.
    service_cli::post(&store, &made.room, "opened", "Ticket 118 was opened", WAIT).unwrap();
    let other = ask("ticket-119", ROOM, &[ANA]).unwrap();
    assert!(!other.found && other.room != made.room);
    drop(serving);

    let (installation, _) = server_install::open(&data, wall_ms()).unwrap();
    let rooms = &installation.rooms;
    assert_eq!(members(rooms, &made.room), with_service(&[(ANA, Role::Owner), (BO, Role::Member)]));
    let of_bo: Vec<_> = rooms.server().rooms_of(BO).into_iter().map(|info| (info.slug, info.name)).collect();
    assert_eq!(of_bo, [(made.room.clone(), ROOM.to_owned())]);
    drop(installation);
    let _serving = Serving::start(&data);
    assert_eq!(ask(RECORD, ROOM, &[ANA, BO]), found(&[]));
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

fn ask(rooms: &mut DurableServer, service: &str, record: &str, people: &[&str], now_ms: u64) -> Result<LinkedRoom, LinkedError> {
    rooms.service_room(service, Wanted { record, name: ROOM, people: &named(people) }, &Everyone, now_ms)
}

/// `actor` makes `change` to `person`, who is a `seen`.
fn change(rooms: &mut DurableServer, room: &str, actor: &str, person: &str, change: MemberChange, seen: MemberRole) {
    rooms.change_member(actor, &Asked { room, person, change, seen }, &Everyone, 0).unwrap();
}

/// The words of the lines in `room` that say something about it.
fn lines(rooms: &DurableServer, room: &str) -> Vec<String> {
    let Since::Events(events) = rooms.server().room(room).unwrap().sync(ANA, 0).unwrap() else { panic!("the room's log has a gap") };
    events.into_iter().filter(|(_, event)| event.kind == EventKind::RoomLine).map(|(_, event)| event.html).collect()
}

#[test]
fn the_people_decide_who_stays_and_a_service_that_asks_again_changes_nothing_of_it() {
    let scratch = Scratch::new("b");
    let journal = scratch.0.join("journal");
    let mut rooms = DurableServer::open(&journal).unwrap();
    let dee = "dee@example.org";
    let room = ask(&mut rooms, TICKETS, RECORD, &[ANA, BO, CY], 0).unwrap().room;
    // Bo leaves, Ana takes Cy out and puts Dee in and takes them out: none of them is put back.
    change(&mut rooms, &room, BO, BO, MemberChange::Remove, MemberRole::Member);
    change(&mut rooms, &room, ANA, CY, MemberChange::Remove, MemberRole::Member);
    change(&mut rooms, &room, ANA, dee, MemberChange::Add, MemberRole::Member);
    change(&mut rooms, &room, ANA, dee, MemberChange::Remove, MemberRole::Member);
    let head = rooms.server().room(&room).unwrap().head();
    let everyone = [ANA, BO, CY, dee];
    let same = |rooms: &mut DurableServer| {
        let found = ask(rooms, TICKETS, RECORD, &everyone, 0).unwrap();
        assert_eq!((found.room.as_str(), found.found, found.absent), (room.as_str(), true, named(&[BO, CY, dee])));
        assert_eq!((members(rooms, &room), rooms.server().room(&room).unwrap().head()), (with_service(&[(ANA, Role::Owner)]), head));
    };
    same(&mut rooms);
    drop(rooms);
    let mut rooms = DurableServer::open(&journal).unwrap();
    same(&mut rooms);

    // Someone new is put in by the service, and the room says so.
    let eve = "eve@example.org";
    assert!(ask(&mut rooms, TICKETS, RECORD, &[eve], 0).unwrap().absent.is_empty());
    assert_eq!(lines(&rooms, &room).last(), Some(&format!("{TICKETS} added {eve}.")));
    change(&mut rooms, &room, eve, eve, MemberChange::Remove, MemberRole::Member);
    assert_eq!(ask(&mut rooms, TICKETS, RECORD, &[eve], 0).unwrap().absent, named(&[eve]));
    // An owner who makes the service a member lets it stay and put nobody in.
    change(&mut rooms, &room, ANA, TICKETS, MemberChange::MakeMember, MemberRole::Admin);
    let found = ask(&mut rooms, TICKETS, RECORD, &["fay@example.org", ANA], 0).unwrap();
    assert_eq!((found.found, found.absent), (true, named(&["fay@example.org"])));
    // Taken out, it is told so, and gets no other room for the record.
    change(&mut rooms, &room, ANA, TICKETS, MemberChange::Remove, MemberRole::Member);
    let count = rooms.server().rooms_of(ANA).len();
    assert_eq!(ask(&mut rooms, TICKETS, RECORD, &[ANA], 0), Err(LinkedError::TakenOut));
    assert_eq!(rooms.server().rooms_of(ANA).len(), count);

    // Another service's record of the same name is another record.
    let theirs = ask(&mut rooms, "service:billing", RECORD, &[ANA], 0).unwrap();
    assert!(!theirs.found && theirs.room != room);
}

#[test]
fn rooms_in_a_day_people_in_a_room_and_changes_in_a_moment_are_bounded() {
    let scratch = Scratch::new("c");
    let journal = scratch.0.join("journal");
    let mut rooms = DurableServer::open(&journal).unwrap();
    let crowd: Vec<String> = (0..MAX_ROOM_MEMBERS).map(|n| format!("p{n:03}@example.org")).collect();
    let crowd: Vec<&str> = crowd.iter().map(String::as_str).collect();
    let (last, first) = crowd.split_last().unwrap();
    // Some day.
    let start = 1_800_000_000_000;
    // The service takes one place itself.
    let room = ask(&mut rooms, TICKETS, "full", first, start).unwrap().room;
    assert_eq!(members(&rooms, &room).len(), MAX_ROOM_MEMBERS);
    assert_eq!(ask(&mut rooms, TICKETS, "full", &[last], start), Err(LinkedError::Full));
    assert_eq!(members(&rooms, &room).len(), MAX_ROOM_MEMBERS);

    // All in one moment: refused after a while, and finding a room still works.
    let refused =
        (0..MAX_LINKED_ROOMS_A_DAY).find(|n| ask(&mut rooms, TICKETS, &format!("moment-{n}"), &[ANA], start) == Err(LinkedError::RateLimited));
    assert!(refused.is_some() && ask(&mut rooms, TICKETS, "moment-0", &[ANA], start).unwrap().found);

    // A room a minute, until the day's are made; another service is not held up, and the next day is another.
    let minute = 60_000;
    let made = 1 + refused.unwrap();
    let day = |rooms: &mut DurableServer| ask(rooms, TICKETS, "one-more", &[ANA], start + minute * 1_000);
    for n in made..MAX_LINKED_ROOMS_A_DAY {
        assert!(!ask(&mut rooms, TICKETS, &format!("record-{n}"), &[ANA], start + minute * n as u64).unwrap().found);
    }
    assert_eq!(day(&mut rooms), Err(LinkedError::TooMany));
    drop(rooms);
    let mut rooms = DurableServer::open(&journal).unwrap();
    assert_eq!(day(&mut rooms), Err(LinkedError::TooMany));
    assert!(ask(&mut rooms, TICKETS, "moment-0", &[ANA, BO], start + minute * 1_000).unwrap().found);
    assert!(!ask(&mut rooms, "service:billing", "one-more", &[ANA], start + minute * 1_000).unwrap().found);
    assert!(!ask(&mut rooms, TICKETS, "one-more", &[ANA], start + minute * 3_000).unwrap().found);
}

#[test]
fn a_persons_connection_cannot_ask_for_a_records_room() {
    let scratch = Scratch::new("d");
    let mut rooms = DurableServer::open(&scratch.0.join("journal")).unwrap();
    let side = ServerSide { min_version: 1, max_version: 1, features: u32::MAX, name: "test".to_owned() };
    let hello = Hello { min_version: 1, max_version: 1, features: u32::MAX, client: "test".to_owned() };
    let mut person = Session::new(BO, side);
    person.receive_durable_with(&mut rooms, &Everyone, &frame::encode(&encode_hello(&hello).unwrap()).unwrap(), 0).unwrap();
    let request = Request::ServiceRoom { record: RECORD.to_owned(), name: ROOM.to_owned(), people: named(&[ANA, BO]) };
    let asked = frame::encode(&encode_request(1, &request).unwrap()).unwrap();
    let answer = person.receive_durable_with(&mut rooms, &Everyone, &asked, 0).unwrap();
    let answer = frame::read_frame(&mut &answer[..], frame::MAX_FRAME).unwrap().unwrap();
    assert_eq!(decode_response(answer.payload()).unwrap(), (1, Response::Error { code: E_NOT_ALLOWED, detail: String::new() }));
    assert!(rooms.server().rooms_of(ANA).is_empty() && rooms.server().rooms_of(BO).is_empty());
}
