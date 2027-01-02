//! T551: a service follows all the rooms it may read with one command. Against the real server program: it sees its rooms
//! and learns nothing of what happens in one it may not read; every message, edit and deletion of the others is printed
//! once, also after a stop, and again rather than never when its place could not be kept; its own posts are left out; and
//! it goes on when the server comes back. Unix (the commands reach a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli;
use crewcraft::service_news::{self, NewsError, Note, Until};
use crewcraft_proto::service_rooms::MAX_ROOMS;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;
use serde_json::{Value, json};

const ANA: &str = "ana@example.org";
const HELPER: &str = "service:helper";
const WAIT: Duration = Duration::from_secs(10);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc551{name}{}", std::process::id()));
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

/// With the server stopped, change its rooms as people would from their apps.
fn meanwhile<T>(data: &Path, change: impl FnOnce(&mut DurableServer) -> T) -> T {
    let (mut installation, _) = server_install::open(data, wall_ms()).unwrap();
    change(&mut installation.rooms)
}

/// The service's side: its store, its places file, and what it prints.
struct Bot {
    store: PathBuf,
    places: PathBuf,
}

impl Bot {
    fn news(&self, until: Until) -> Result<Vec<Value>, NewsError> {
        self.news_into(until, &mut Vec::new(), &mut |_| ())
    }

    fn news_into(&self, until: Until, out: &mut Vec<u8>, note: &mut dyn FnMut(Note)) -> Result<Vec<Value>, NewsError> {
        service_news::follow(&self.store, &self.places, until, WAIT, out, note)?;
        Ok(String::from_utf8(out.clone()).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect())
    }
}

/// Of each line, its room and its text, or what else it says.
fn said(lines: &[Value]) -> Vec<(String, String)> {
    let text = |line: &Value| match line["text"].as_str() {
        Some(_) if line["deleted"] == json!(true) => "(deleted)".to_owned(),
        Some(text) => text.to_owned(),
        None => ["missed", "again"].into_iter().find(|word| line[*word] == json!(true)).unwrap().to_owned(),
    };
    lines.iter().map(|line| (line["room"].as_str().unwrap().to_owned(), text(line))).collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected.iter().map(|(room, text)| ((*room).to_owned(), (*text).to_owned())).collect()
}

/// Ana's rooms "Hours", "Lunch" and "Secret" with the service in each, the server that has them, and the enrolled bot,
/// which may read all but "Secret".
struct Fixture {
    data: PathBuf,
    bot: Bot,
    serving: Option<Serving>,
    scratch: Scratch,
}

const HOURS: &str = "hours";
const LUNCH: &str = "lunch";
const SECRET: &str = "secret";

impl Fixture {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(name);
        let data = scratch.0.join("data");
        // The recorded listen address cannot be port zero.
        let listen = format!("127.0.0.1:{}", port::free_port()).parse().unwrap();
        drop(server_install::create(&data, &ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen }, wall_ms()).unwrap());
        let invitation = scratch.0.join("invitation");
        server("service", &data, &["helper", "--invitation-file", invitation.to_str().unwrap()]).unwrap();
        let bot = Bot { store: scratch.0.join("store"), places: scratch.0.join("places.json") };
        let mut fixture = Self { data, bot, serving: None, scratch };
        fixture.away(|rooms| {
            for name in ["Hours", "Lunch", "Secret"] {
                let room = rooms.create_room(ANA, name).unwrap();
                rooms.post(&room, ANA, "from before", wall_ms()).unwrap();
                rooms.add_member(&room, ANA, HELPER, Role::Member).unwrap();
            }
            for room in [HOURS, LUNCH] {
                assert!(rooms.let_service_read(room, ANA, HELPER, true, wall_ms()).unwrap());
            }
        });
        let link = service_cli::read_invitation(&mut File::open(&invitation).unwrap()).unwrap();
        service_cli::enroll(&link, &fixture.bot.store, "host-1", WAIT).unwrap();
        fixture
    }

    /// Change the rooms as people would from their apps, with the server stopped, and start it again.
    fn away<T>(&mut self, change: impl FnOnce(&mut DurableServer) -> T) -> T {
        self.serving = None;
        let done = meanwhile(&self.data, change);
        self.serving = Some(Serving::start(&self.data));
        done
    }
}

fn post(rooms: &mut DurableServer, room: &str, author: &str, text: &str) -> u64 {
    rooms.post(room, author, text, wall_ms()).unwrap()
}

#[test]
fn a_service_sees_its_rooms_and_nothing_of_what_happens_where_it_may_not_read() {
    let mut fixture = Fixture::new("rooms");
    let rooms = |fixture: &Fixture| service_cli::rooms_keeping(&fixture.bot.store, WAIT).unwrap().0;
    let before = rooms(&fixture);
    let brief: Vec<_> = before.iter().map(|room| (room.room.as_str(), room.name.as_str(), room.head.is_some())).collect();
    assert_eq!(brief, [(HOURS, "Hours", true), (LUNCH, "Lunch", true), (SECRET, "Secret", false)]);
    let made = fixture.away(|rooms| {
        let cursor = post(rooms, HOURS, ANA, "2h at Smith");
        post(rooms, SECRET, ANA, "not for a service");
        for n in 0..MAX_ROOMS {
            let room = rooms.create_room(ANA, &format!("Room {n}")).unwrap();
            rooms.add_member(&room, ANA, HELPER, Role::Member).unwrap();
        }
        cursor
    });
    let after = rooms(&fixture);
    assert_eq!((after[0].head, &after[1]), (Some(made), &before[1]));
    assert!(after[2..].iter().all(|room| room.head.is_none()));
    assert_eq!(after.len(), MAX_ROOMS + 3, "more than one page has");
    assert!(after.is_sorted_by(|a, b| a.room < b.room), "each once");
}

#[test]
fn every_change_in_the_rooms_it_may_read_is_printed_once() {
    let mut fixture = Fixture::new("once");
    assert_eq!(fixture.bot.news(Until::Now), Ok(vec![]), "nothing from before it could read");
    let first = fixture.away(|rooms| {
        post(rooms, SECRET, ANA, "not for a service");
        post(rooms, LUNCH, ANA, "soup?\n{\"room\":\"secret\"}");
        post(rooms, HOURS, HELPER, "How long were you there?");
        post(rooms, HOURS, ANA, "2h at Smith")
    });
    let lines = fixture.bot.news(Until::Now).unwrap();
    assert_eq!(said(&lines), pairs(&[(HOURS, "2h at Smith"), (LUNCH, "soup?\n{\"room\":\"secret\"}")]), "not its own");
    assert_eq!((&lines[0]["message"], &lines[0]["author"]), (&json!(first), &json!(ANA)));
    assert_eq!(fixture.bot.news(Until::Now), Ok(vec![]));

    fixture.away(|rooms| {
        rooms.edit(HOURS, ANA, first, "3h at Smith", wall_ms()).unwrap();
        let gone = post(rooms, HOURS, ANA, "and 1h at Jones");
        rooms.delete(HOURS, ANA, gone).unwrap();
    });
    assert_eq!(said(&fixture.bot.news(Until::Now).unwrap()), pairs(&[(HOURS, "3h at Smith"), (HOURS, "(deleted)")]));

    // Its reading was ended for a while: what was written then is not shown, and that is said.
    fixture.away(|rooms| {
        rooms.let_service_read(HOURS, ANA, HELPER, false, wall_ms()).unwrap();
        post(rooms, HOURS, ANA, "between us");
        rooms.let_service_read(HOURS, ANA, HELPER, true, wall_ms()).unwrap();
        post(rooms, HOURS, ANA, "back to work");
    });
    assert_eq!(said(&fixture.bot.news(Until::Now).unwrap()), pairs(&[(HOURS, "missed"), (HOURS, "back to work")]));
}

#[test]
fn a_place_that_was_not_kept_or_is_not_from_here_never_loses_a_message() {
    let mut fixture = Fixture::new("kept");
    fixture.away(|rooms| post(rooms, HOURS, ANA, "2h at Smith"));
    // Printing fails: the place stays where it was.
    struct Full;
    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(ErrorKind::StorageFull.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let bot = &fixture.bot;
    let full = service_news::follow(&bot.store, &bot.places, Until::Now, WAIT, &mut Full, &mut |_| ());
    assert_eq!(full, Err(NewsError::NotPrinted(ErrorKind::StorageFull)));
    // Nor can it be kept in a folder that is not there.
    let nowhere = Bot { store: bot.store.clone(), places: fixture.scratch.0.join("no/places.json") };
    assert!(matches!(nowhere.news(Until::Now), Err(NewsError::NotKept(_))));
    let expected = pairs(&[(HOURS, "2h at Smith")]);
    assert_eq!(said(&bot.news(Until::Now).unwrap()), expected);

    // A place past the room's end: the server is an older copy than the one it is from.
    let text = fs::read_to_string(&bot.places).unwrap();
    let mut kept: Value = serde_json::from_str(&text).unwrap();
    kept["rooms"][HOURS] = json!(1_000);
    fs::write(&bot.places, kept.to_string()).unwrap();
    assert_eq!(said(&bot.news(Until::Now).unwrap()), pairs(&[(HOURS, "again"), (HOURS, "2h at Smith")]));

    // Another service's file, and one that is no places file, are refused and left as they are.
    kept["service"] = json!("service:billing");
    for (text, error) in [(kept.to_string(), NewsError::OtherPlaces), ("{}x".to_owned(), NewsError::Places(ErrorKind::InvalidData))] {
        fs::write(&bot.places, &text).unwrap();
        assert_eq!(bot.news(Until::Now), Err(error));
        assert_eq!(fs::read_to_string(&bot.places).unwrap(), text);
    }
}

#[test]
fn waiting_ends_with_the_first_news_and_outlasts_a_server_that_is_away() {
    let mut fixture = Fixture::new("wait");
    let bot = Bot { store: fixture.bot.store.clone(), places: fixture.bot.places.clone() };
    let (told, notes) = mpsc::channel();
    let waiting = thread::spawn(move || {
        let mut note = |note: Note| told.send(note).unwrap();
        bot.news_into(Until::Something, &mut Vec::new(), &mut note).map(|lines| said(&lines))
    });
    // It is connected once it looked at its certificate.
    assert!(matches!(notes.recv_timeout(WAIT).unwrap(), Note::Certificate(_)));
    fixture.serving = None;
    assert!(matches!(notes.recv_timeout(WAIT).unwrap(), Note::Lost(_)));
    assert!(!waiting.is_finished());
    fixture.away(|rooms| post(rooms, LUNCH, ANA, "soup?"));
    assert_eq!(waiting.join().unwrap(), Ok(pairs(&[(LUNCH, "soup?")])));
    assert!(notes.try_iter().any(|note| note == Note::Back));

    fixture.serving = None;
    assert!(matches!(fixture.bot.news(Until::Now), Err(NewsError::Service(_))), "without waiting it says so");
}
