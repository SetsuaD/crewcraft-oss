//! T552: people write to a service account, such as a bot, as they write to a person, once its operator lets them. Against
//! the real server program: until then nobody finds it; then they do, it is told what they write and that it is written to
//! it, and its answer is in the same room; it may write first, to people with an account; the room is the person's, who can
//! take it out; and nobody can put it in a room of others. All of it holds after a restart. Unix (the commands reach a
//! running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli::{self, Posted, ServiceError};
use crewcraft::service_news::{self, Until};
use crewcraft_server::audit_file;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_CONFLICT, E_NO_SUCH_PERSON, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::new_room::{Accounts, NewRoomError, People};
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_service::EventKind;
use serde_json::{Value, json};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const HELPER: &str = "service:helper";
const WAIT: Duration = Duration::from_secs(10);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc552{name}{}", std::process::id()));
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

/// Run the server binary with no terminal, as a script does: what it printed, or why it failed.
fn server(command: &str, data: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new(env!("CARGO_BIN_EXE_crewcraft-server")).arg(command).arg(data).args(args).stdin(Stdio::null()).output().unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
    if output.status.success() { Ok(text(output.stdout)) } else { Err(text(output.stderr)) }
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

/// The server, with Ana, Bo and Cy named and the service "helper" enrolled.
struct Fixture {
    data: PathBuf,
    store: PathBuf,
    places: PathBuf,
    serving: Option<Serving>,
    _scratch: Scratch,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(name);
        let data = scratch.0.join("data");
        // The recorded listen address cannot be port zero.
        let listen = format!("127.0.0.1:{}", port::free_port()).parse().unwrap();
        let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen };
        let (mut installation, _) = server_install::create(&data, &config, wall_ms()).unwrap();
        for person in [ANA, BO, CY] {
            installation.accounts.expect_person(person).unwrap();
        }
        drop(installation);
        let invitation = scratch.0.join("invitation");
        server("service", &data, &["helper", "--invitation-file", invitation.to_str().unwrap()]).unwrap();
        let (store, places) = (scratch.0.join("store"), scratch.0.join("places.json"));
        let serving = Some(Serving::start(&data));
        let link = service_cli::read_invitation(&mut File::open(&invitation).unwrap()).unwrap();
        service_cli::enroll(&link, &store, "host-1", WAIT).unwrap();
        Self { data, store, places, serving, _scratch: scratch }
    }

    /// Change the rooms as people would from their apps, with the server stopped, and start it again.
    fn away<T>(&mut self, change: impl FnOnce(&mut DurableServer, &dyn People) -> T) -> T {
        self.serving = None;
        let (mut installation, _) = server_install::open(&self.data, wall_ms()).unwrap();
        let done = change(&mut installation.rooms, &Accounts { store: &installation.accounts, authorizer: false });
        drop(installation);
        self.serving = Some(Serving::start(&self.data));
        done
    }

    fn switch(&self, on: &str) -> String {
        server("service-direct", &self.data, &["helper", on]).unwrap()
    }

    /// The service writes to `person`.
    fn write(&self, person: &str, key: &str, text: &str) -> Result<Posted, ServiceError> {
        service_cli::direct_keeping(&self.store, person, key, text, WAIT).map(|(posted, _)| posted)
    }

    /// What the service is told: room, whether it is written to directly, author and text.
    fn news(&self) -> Vec<(String, bool, String, String)> {
        let mut out = Vec::new();
        service_news::follow(&self.store, &self.places, Until::Now, WAIT, &mut out, &mut |_| ()).unwrap();
        let text = |line: &Value, name: &str| line[name].as_str().unwrap().to_owned();
        let lines = String::from_utf8(out).unwrap();
        let lines = lines.lines().map(|line| serde_json::from_str(line).unwrap());
        lines.map(|line: Value| (text(&line, "room"), line["direct"] == json!(true), text(&line, "author"), text(&line, "text"))).collect()
    }
}

/// What was posted in `room`, as `person` reads it: who and what.
fn posted(rooms: &DurableServer, room: &str, person: &str) -> Vec<(String, String)> {
    let Since::Events(events) = rooms.server().room(room).unwrap().sync(person, 0).unwrap() else { panic!("the room's log has a gap") };
    events.into_iter().filter(|(_, event)| event.kind == EventKind::Posted).map(|(_, event)| (event.actor, event.html)).collect()
}

fn refused(code: u16) -> Result<Posted, ServiceError> {
    Err(ServiceError::NotPosted(code))
}

#[test]
fn people_write_to_a_service_that_takes_messages_and_it_answers_there() {
    let mut fixture = Fixture::new("ask");
    // Nobody can, and nobody learns there is one, until the operator says so.
    let hidden = |rooms: &mut DurableServer, known: &dyn People| {
        assert_eq!(known.find("helper", ANA).people, [""; 0]);
        assert_eq!(known.find(HELPER, ANA).people, [""; 0]);
        assert_eq!(rooms.open_direct(CY, HELPER, known, wall_ms()), Err(NewRoomError::NoSuchPerson));
    };
    fixture.away(hidden);
    assert_eq!(fixture.write(ANA, "k", "Hello"), refused(E_NOT_ALLOWED));
    assert!(fixture.switch("on").contains("may write to the service helper now"));
    assert!(fixture.switch("on").contains("already"));

    let room = fixture.away(|rooms, known| {
        assert_eq!(known.find("helper", ANA).people, [HELPER]);
        // It is still nobody to put in a room of others.
        let group = rooms.create_group(ANA, "Plans", &[HELPER.to_owned()], known, wall_ms());
        assert_eq!(group, Err(NewRoomError::NoSuchPerson));
        let room = rooms.open_direct(ANA, HELPER, known, wall_ms()).unwrap();
        assert_eq!(rooms.server().room(&room).unwrap().members(), [(ANA.to_owned(), Role::Owner), (HELPER.to_owned(), Role::Member)]);
        rooms.post(&room, ANA, "How many hours at Smith?", wall_ms()).unwrap();
        let plans = rooms.create_group(ANA, "Plans", &[], known, wall_ms()).unwrap();
        rooms.add_member(&plans, ANA, HELPER, Role::Member).unwrap();
        rooms.let_service_read(&plans, ANA, HELPER, true, wall_ms()).unwrap();
        rooms.post(&plans, ANA, "Lunch?", wall_ms()).unwrap();
        room
    });
    let line = |room: &str, direct: bool, text: &str| (room.to_owned(), direct, ANA.to_owned(), text.to_owned());
    assert_eq!(fixture.news(), [line(&room, true, "How many hours at Smith?"), line("plans", false, "Lunch?")]);
    let own = service_cli::rooms_keeping(&fixture.store, WAIT).unwrap().0;
    assert_eq!(own.iter().map(|room| (room.room.as_str(), room.direct)).collect::<Vec<_>>(), [(room.as_str(), true), ("plans", false)]);

    let answer = fixture.write(ANA, "a-1", "Two.").unwrap();
    assert!(!answer.found);
    assert_eq!(fixture.write(ANA, "a-1", "Two."), Ok(Posted { cursor: answer.cursor, found: true }));
    assert_eq!(fixture.write(ANA, "a-1", "Three."), refused(E_CONFLICT));

    // The operator ends it: no new ones, and the one there is goes on.
    assert!(fixture.switch("off").contains("no longer"));
    fixture.away(|rooms, known| {
        hidden(rooms, known);
        assert_eq!(rooms.open_direct(ANA, HELPER, known, wall_ms()).as_ref(), Ok(&room));
        let texts: Vec<String> = posted(rooms, &room, ANA).into_iter().map(|(author, text)| format!("{author}: {text}")).collect();
        assert_eq!(texts.len(), 2);
        assert!(texts[1].starts_with(HELPER) && texts[1].contains("Two."), "{texts:?}");
    });
    assert!(!fixture.write(ANA, "a-2", "Anything else?").unwrap().found);
    assert_eq!(fixture.write(BO, "b-1", "Hello"), refused(E_NOT_ALLOWED));
    // Nor does anyone find one that was removed while it took messages.
    fixture.switch("on");
    server("service-remove", &fixture.data, &["helper"]).unwrap();
    fixture.away(hidden);

    let log: Vec<String> = audit_file::read(&fixture.data).unwrap().into_iter().map(|entry| format!("{entry:?}")).collect();
    assert_eq!(log.iter().filter(|entry| entry.contains("service.direct")).count(), 3, "each change, once");
}

#[test]
fn a_service_writes_first_and_the_person_can_take_it_out() {
    let mut fixture = Fixture::new("first");
    fixture.switch("on");
    for nobody in ["stranger@example.org", "ana", HELPER] {
        assert_eq!(fixture.write(nobody, "k", "Hello"), refused(E_NO_SUCH_PERSON), "{nobody}");
    }
    assert!(fixture.write(BO, "empty", " ").is_err());
    fixture.away(|rooms, _| assert!(rooms.server().rooms_of(BO).is_empty(), "no room for a message that was refused"));

    let first = fixture.write(BO, "b-1", "You forgot Friday.").unwrap();
    let room = fixture.away(|rooms, _| {
        let own = rooms.server().rooms_of(BO);
        assert_eq!(own.len(), 1);
        let room = own[0].slug.clone();
        assert_eq!(rooms.server().room(&room).unwrap().role(BO), Some(Role::Owner));
        assert_eq!(posted(rooms, &room, BO).len(), 1);
        rooms.post(&room, BO, "8 hours", wall_ms()).unwrap();
        room
    });
    assert_eq!(fixture.news(), [(room.clone(), true, BO.to_owned(), "8 hours".to_owned())]);

    // Bo has had enough of it: it writes to him no more, there or in another room.
    fixture.away(|rooms, _| rooms.remove_member(&room, BO, HELPER).unwrap());
    assert_eq!(fixture.write(BO, "b-2", "And Monday?"), refused(E_NOT_ALLOWED));
    assert_eq!(fixture.write(BO, "b-1", "You forgot Friday."), Ok(Posted { cursor: first.cursor, found: true }));
    let next = fixture.away(|rooms, known| {
        assert_eq!(rooms.server().rooms_of(BO).len(), 1);
        rooms.open_direct(BO, HELPER, known, wall_ms()).unwrap()
    });
    assert_ne!(next, room);
    assert!(!fixture.write(BO, "b-2", "And Monday?").unwrap().found);

    // Someone else joins: what is meant for Bo alone goes to a new room.
    fixture.away(|rooms, _| rooms.add_member(&next, BO, CY, Role::Member).unwrap());
    fixture.write(BO, "b-3", "Your pay changed.").unwrap();
    fixture.away(|rooms, _| {
        assert!(posted(rooms, &next, CY).iter().all(|(_, text)| !text.contains("pay")));
        assert_eq!(rooms.server().rooms_of(BO).len(), 3);
    });
}
