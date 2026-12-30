//! T577: the operator says how long messages are kept, for the server and for a room, and what a case holds; the real server
//! program removes what is old while it runs, and only with a line in the audit log. Unix (the commands reach a running server
//! over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::keeping::Held;
use crewcraft_server_core::room::Role;

const ANA: &str = "ana@example.org";
const BOB: &str = "bob@example.org";
const DAY: u64 = 24 * 60 * 60 * 1000;

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc577{name}{}", std::process::id()));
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

/// A stopped server with two rooms, by their short names. In each Ana and Bob wrote 100 days ago, and Ana now.
struct Fixture {
    scratch: Scratch,
    plans: String,
    case: String,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(name);
        let data = scratch.0.join("data");
        let listen = format!("127.0.0.1:{}", port::free_port()).parse().unwrap();
        let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen };
        drop(server_install::create(&data, &config, wall_ms()).unwrap());
        for person in [ANA, BOB] {
            server("person-add", &data, &[person]).unwrap();
        }
        let (mut installation, _) = server_install::open(&data, wall_ms()).unwrap();
        let rooms = &mut installation.rooms;
        let [plans, case] = ["Plans", "Case"].map(|name| {
            let room = rooms.create_room(ANA, name).unwrap();
            rooms.add_member(&room, ANA, BOB, Role::Member).unwrap();
            rooms.post(&room, ANA, "old words of ana", wall_ms() - 100 * DAY).unwrap();
            rooms.post(&room, BOB, "old words of bob", wall_ms() - 100 * DAY).unwrap();
            room
        });
        for room in [&plans, &case] {
            rooms.post(room, ANA, "new words", wall_ms()).unwrap();
        }
        Self { scratch, plans, case }
    }

    fn data(&self) -> PathBuf {
        self.scratch.0.join("data")
    }

    fn run(&self, command: &str, args: &[&str]) -> Result<String, String> {
        server(command, &self.data(), args)
    }

    /// Let the last change of the rules be two days ago, as if the server had run since.
    fn two_days_later(&self) {
        let (mut installation, _) = server_install::open(&self.data(), wall_ms()).unwrap();
        assert!(installation.rooms.hold("waiting", Some(Held::Room(self.case.clone())), wall_ms() - 2 * DAY).unwrap());
    }
}

/// Wait until `done` says so.
#[track_caller]
fn until(done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "it did not happen");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn what_is_old_goes_while_the_server_runs() {
    let fixture = Fixture::new("g");
    let (plans, case) = (fixture.plans.as_str(), fixture.case.as_str());
    assert!(fixture.run("retention", &[]).unwrap().starts_with("everything\tforever\n"));
    let serving = Serving::start(&fixture.data());
    let told = fixture.run("retention", &["30"]).unwrap();
    assert!(told.contains("for 30 days") && told.contains("from a day from now on"), "{told}");
    assert!(fixture.run("retention", &["30"]).unwrap().contains("as before"));
    fixture.run("hold", &["2026-7", "--person", BOB]).unwrap();
    let shown = fixture.run("retention", &[]).unwrap();
    for line in ["everything\t30 days", &format!("hold 2026-7: person {BOB}"), "to remove\t2 messages in 2 rooms, not before "] {
        assert!(shown.contains(line), "no {line:?} in {shown}");
    }
    drop(serving);
    fixture.two_days_later();
    assert!(fixture.run("retention", &[]).unwrap().contains("to remove\t1 messages in 1 rooms\n"));

    let serving = Serving::start(&fixture.data());
    until(|| fixture.run("retention", &[]).unwrap().contains("to remove\t0 messages"));
    drop(serving);
    let (installation, _) = server_install::open(&fixture.data(), wall_ms()).unwrap();
    let left = |room: &str, words: &str| installation.rooms.search(ANA, words, 10).iter().filter(|hit| hit.slug == room).count();
    assert_eq!((left(plans, "old"), left(plans, "bob"), left(plans, "new")), (1, 1, 1));
    assert_eq!(left(case, "old"), 2);
    drop(installation);
    let audit = fixture.run("audit", &[]).unwrap();
    for line in ["retention.set server 30".to_owned(), format!("hold.begin 2026-7 person {BOB}"), "retention.remove 1 messages in 1 rooms".to_owned()]
    {
        assert!(audit.contains(&line), "no {line:?} in {audit}");
    }
}

#[test]
fn nothing_goes_without_the_audit_log() {
    let fixture = Fixture::new("a");
    fixture.run("retention", &["30"]).unwrap();
    fixture.two_days_later();
    fs::write(fixture.data().join("audit.log"), "somebody changed this\n").unwrap();
    let _serving = Serving::start(&fixture.data());
    // The server looks as soon as it runs, and twice a second whether it is time to look.
    std::thread::sleep(Duration::from_secs(2));
    assert!(fixture.run("retention", &[]).unwrap().contains("to remove\t2 messages"));
}

#[test]
fn a_room_and_a_case_with_the_server_running_or_not() {
    let fixture = Fixture::new("r");
    let (plans, case) = (fixture.plans.as_str(), fixture.case.as_str());
    let refused = |command: &str, args: &[&str], why: &str| {
        let told = fixture.run(command, args).unwrap_err();
        assert!(told.contains(why), "{told}");
    };
    for running in [false, true] {
        let _serving = running.then(|| Serving::start(&fixture.data()));
        fixture.run("retention", &["7", "--room", plans]).unwrap();
        fixture.run("retention", &["forever", "--room", case]).unwrap();
        fixture.run("hold", &["2026-7", "--everything"]).unwrap();
        fixture.run("hold", &["2026-7", "--room", plans]).unwrap();
        let shown = fixture.run("retention", &[]).unwrap();
        for line in
            [format!("room {plans}\t7 days"), format!("room {case}\tforever"), "hold 2026-7: everything".into(), format!("hold 2026-7: room {plans}")]
        {
            assert!(shown.contains(&line), "no {line:?} in {shown}");
        }
        fixture.run("retention", &["server", "--room", plans]).unwrap();
        fixture.run("retention", &["server", "--room", case]).unwrap();
        fixture.run("hold-end", &["2026-7"]).unwrap();
        assert_eq!(fixture.run("retention", &[]).unwrap(), "everything\tforever\nto remove\t0 messages in 0 rooms\n");
        refused("retention", &["7", "--room", "no-such-room"], "no such room");
        refused("retention", &["0"], "from 1 to");
        refused("retention", &["server"], "from 1 to");
        refused("hold", &["2026-7", "--person", "cy@example.org"], "nobody with the address");
        refused("hold", &["two words", "--everything"], "without spaces");
        refused("hold-end", &["2026-7"], "nothing is held");
    }
}
