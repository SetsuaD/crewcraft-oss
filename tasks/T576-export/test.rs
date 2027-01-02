//! T576: `export` of the real server program writes everything a person wrote or a room holds, and nothing of anybody else;
//! says what is missing; can be checked afterwards; and is not made unseen. Unix (the command reaches a running server
//! over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crewcraft_proto::library::{Change, TOP};
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::new_room::Accounts;
use crewcraft_server_core::room::Role;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const ANA: &str = "ana@example.org";
const BOB: &str = "bob@example.org";
/// 2026-03-01T00:00:00Z.
const FIRST: u64 = 1_772_323_200_000;
const DAY: u64 = 24 * 60 * 60 * 1000;

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc576{name}{}", std::process::id()));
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

/// A stopped server with a room, a direct message and Ana's own notes, by their short names.
struct Fixture {
    scratch: Scratch,
    room: String,
    direct: String,
    notes: String,
}

/// Bob's plan, as `ana` called it: not a name that every system takes.
const PLAN: &str = "plan: <final> 100%?.txt";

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
        let LabInstallation { accounts, rooms, .. } = &mut installation;
        // The limit on how fast somebody writes goes by these times too.
        let mut now = FIRST;
        let mut next = || {
            now += 1000;
            now
        };
        let room = rooms.create_room(ANA, "Site <north>").unwrap();
        rooms.add_member(&room, ANA, BOB, Role::Member).unwrap();
        let asked = rooms.post(&room, BOB, "the words of bob", next()).unwrap();
        let first = rooms.post(&room, ANA, "a first draft", next()).unwrap();
        rooms.edit(&room, ANA, first, "1 < 2 & so on", next()).unwrap();
        rooms.reply(&room, ANA, asked, "an answer", next()).unwrap();
        let regretted = rooms.post(&room, ANA, "regretted", next()).unwrap();
        rooms.delete(&room, ANA, regretted).unwrap();
        let mut upload = |who: &str, name: &str, bytes: &[u8]| {
            let upload = rooms.begin_upload(who, &room, name, bytes.len() as u64, Sha256::digest(bytes).into(), next()).unwrap();
            rooms.upload_chunk(who, &upload, 0, bytes, next()).unwrap();
            rooms.finish_upload(who, &upload, next()).unwrap()
        };
        let plan = upload(ANA, PLAN, b"the whole plan");
        let (one, two) = (upload(ANA, "list.txt", b"list of ana"), upload(BOB, "list.txt", b"list of bob"));
        rooms.post_files(&room, ANA, "see the plan", &[plan], next()).unwrap();
        let folder = rooms.change_library(ANA, &room, &Change::NewFolder { folder: TOP, name: "Lists".into() }, next()).unwrap();
        let list = rooms.change_library(ANA, &room, &Change::NewDocument { folder, name: "list.txt".into(), file: one }, next()).unwrap();
        rooms.change_library(BOB, &room, &Change::NewVersion { entry: list, seen: 1, file: two }, next()).unwrap();
        rooms.post(&room, ANA, "just before midnight", FIRST + DAY - 1).unwrap();
        rooms.post(&room, ANA, "at midnight", FIRST + DAY).unwrap();
        let people = Accounts { store: &*accounts, authorizer: false };
        let direct = rooms.open_direct(ANA, BOB, &people, FIRST + 2 * DAY).unwrap();
        rooms.post(&direct, ANA, "to bob alone", FIRST + 2 * DAY).unwrap();
        let notes = rooms.open_direct(ANA, ANA, &people, FIRST + 2 * DAY).unwrap();
        rooms.post(&notes, ANA, "only for myself", FIRST + 2 * DAY).unwrap();
        Self { scratch, room, direct, notes }
    }

    fn data(&self) -> PathBuf {
        self.scratch.0.join("data")
    }

    fn out(&self, name: &str) -> PathBuf {
        self.scratch.0.join(name)
    }

    fn export(&self, name: &str, asked: &[&str]) -> Result<String, String> {
        let out = self.out(name);
        server("export", &self.data(), &[&[out.to_str().unwrap()], asked].concat())
    }

    /// The texts of the messages in an export, in its order.
    fn texts(&self, name: &str) -> Vec<String> {
        lines(&self.out(name), "messages.jsonl").iter().map(|line| line["text"].as_str().unwrap().to_owned()).collect()
    }

    fn audit(&self) -> String {
        server("audit", &self.data(), &[]).unwrap()
    }
}

fn lines(export: &Path, name: &str) -> Vec<Value> {
    fs::read_to_string(export.join(name)).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn manifest(export: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(export.join("manifest.json")).unwrap()).unwrap()
}

fn sha256(bytes: &[u8]) -> String {
    server_install::hex(&Sha256::digest(bytes))
}

/// The paths of all files in `folder`, checked against its `SHA256SUMS`, which names every one but itself.
#[track_caller]
fn checked(folder: &Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(next) = folders.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0, "{} is for its owner only", path.display());
            if path.is_dir() {
                folders.push(path);
            } else {
                found.insert(path.strip_prefix(folder).unwrap().to_str().unwrap().to_owned());
            }
        }
    }
    assert!(found.remove("SHA256SUMS"));
    let sums = fs::read_to_string(folder.join("SHA256SUMS")).unwrap();
    let named: BTreeSet<String> = sums
        .lines()
        .map(|line| {
            let (sum, name) = line.split_once("  ").unwrap();
            assert_eq!(sum, sha256(&fs::read(folder.join(name)).unwrap()), "{name}");
            name.to_owned()
        })
        .collect();
    assert_eq!(found, named);
    found
}

#[test]
fn everything_a_person_wrote_and_nothing_of_others() {
    let fixture = Fixture::new("p");
    let serving = Serving::start(&fixture.data());
    let told = fixture.export("ana", &["--person", ANA]).unwrap();
    let out = fixture.out("ana");
    let files = checked(&out);

    let mut texts = fixture.texts("ana");
    texts.sort();
    assert_eq!(texts, ["1 < 2 & so on", "an answer", "at midnight", "just before midnight", "see the plan", "to bob alone"]);
    let documents = lines(&out, "documents.jsonl");
    assert_eq!(documents.len(), 1, "the version of Bob is not hers");
    assert_eq!((&documents[0]["folders"][0], &documents[0]["version"]), (&"Lists".into(), &1.into()));
    for (what, name) in [("the whole plan", PLAN), ("list of ana", "list.txt")] {
        assert!(files.iter().any(|file| fs::read(out.join(file)).unwrap() == what.as_bytes()), "{name}");
    }
    for file in &files {
        let text = String::from_utf8(fs::read(out.join(file)).unwrap()).unwrap();
        for private in ["the words of bob", "list of bob", "only for myself", "regretted", fixture.notes.as_str()] {
            assert!(!text.contains(private), "{private:?} is in {file}");
        }
        assert!(!file.contains([':', '<', '>', '?']), "{file} is a name for every system");
    }

    // What it said before, what it answers, and which message is not there.
    let messages = lines(&out, "messages.jsonl");
    let said = |text: &str| messages.iter().find(|line| line["text"] == text).unwrap();
    assert_eq!(said("1 < 2 & so on")["earlier"][0]["text"], "a first draft");
    assert_eq!(said("1 < 2 & so on")["sent"], "2026-03-01T00:00:02Z");
    let answer = said("an answer");
    assert!(answer["reply_to"].as_u64().unwrap() < answer["number"].as_u64().unwrap());
    let whole = manifest(&out);
    let rooms = whole["rooms"].as_array().unwrap();
    let site = rooms.iter().find(|room| room["room"] == fixture.room.as_str()).unwrap();
    let deleted = site["deleted_in_room"].as_array().unwrap();
    assert_eq!(deleted.len(), 1);
    assert!(messages.iter().all(|line| line["room"] != fixture.room.as_str() || line["number"] != deleted[0]));
    assert!(rooms.iter().any(|room| room["room"] == fixture.direct.as_str() && room["kind"] == "direct message"));

    // The page shows what was said as it was said, and runs nothing.
    let page = fs::read_to_string(out.join(site["page"].as_str().unwrap())).unwrap();
    assert!(page.contains("1 &lt; 2 &amp; so on") && page.contains("Site &lt;north&gt;") && !page.contains("<north>"), "{page}");

    // Which state of the server it is, and that the audit log knows of it.
    let journal = fs::read(fixture.data().join("rooms.journal")).unwrap();
    assert_eq!(whole["journal"]["sha256"], sha256(&journal).as_str());
    assert_eq!(whole["journal"]["bytes"], journal.len());
    let sums = sha256(&fs::read(out.join("SHA256SUMS")).unwrap());
    assert!(told.contains(&sums), "{told}");
    drop(serving);
    let audit = fixture.audit();
    let at = |line: String| audit.find(&line).unwrap_or_else(|| panic!("no {line:?} in {audit}"));
    assert!(at(format!("export.begin person all {ANA}")) < at(format!("export.made {sums} person {ANA}")));
}

#[test]
fn a_room_for_some_days() {
    let fixture = Fixture::new("r");
    let room = fixture.room.as_str();
    fixture.export("whole", &["--room", room]).unwrap();
    let whole = fixture.texts("whole");
    assert_eq!(whole[0], "the words of bob");
    assert!(!whole.contains(&"to bob alone".to_owned()));
    assert_eq!(lines(&fixture.out("whole"), "documents.jsonl").len(), 2);

    fixture.export("first", &["--room", room, "--to", "2026-03-01"]).unwrap();
    fixture.export("rest", &["--room", room, "--from", "2026-03-02"]).unwrap();
    fixture.export("one", &["--room", room, "--from", "2026-03-02", "--to", "2026-03-02"]).unwrap();
    assert_eq!(fixture.texts("first").last().unwrap(), "just before midnight");
    assert_eq!(fixture.texts("rest"), ["at midnight"]);
    assert_eq!(fixture.texts("one"), ["at midnight"]);
    assert_eq!([fixture.texts("first"), fixture.texts("rest")].concat(), whole);
    for name in ["whole", "first", "rest", "one"] {
        checked(&fixture.out(name));
    }
    assert!(fixture.audit().contains(&format!("export.begin room 2026-03-02..2026-03-02 {room}")));
}

#[test]
fn what_there_is_not_is_refused() {
    let fixture = Fixture::new("n");
    fs::create_dir(fixture.out("there")).unwrap();
    let refused = |name: &str, asked: &[&str], why: &str| {
        let told = fixture.export(name, asked).unwrap_err();
        assert!(told.contains(why), "{told}");
        assert!(!fixture.out("new").exists() && !fixture.out("new.part").exists());
    };
    refused("new", &["--person", "cy@example.org"], "nobody with the address");
    refused("new", &["--room", "no-such-room"], "there is no room");
    // As if there were none: nobody else may know of them.
    refused("new", &["--room", &fixture.notes], "there is no room");
    refused("new", &["--person", ANA, "--from", "2026-3-1"], "is not a day");
    refused("new", &["--person", ANA, "--from", "2026-03-02", "--to", "2026-03-01"], "is after");
    refused("new", &["--person", ANA, "--to"], "followed by a day");
    assert!(!fixture.audit().contains("export."), "nothing was exported so far");
    refused("there", &["--person", ANA], "exists already");
    refused("data/files/new", &["--person", ANA], "cannot be inside");
    assert_eq!(fs::read_dir(fixture.out("there")).unwrap().count(), 0);

    // Somebody who is here and wrote nothing has an export that says so.
    server("person-add", &fixture.data(), &["cy@example.org"]).unwrap();
    fixture.export("cy", &["--person", "cy@example.org"]).unwrap();
    assert_eq!(manifest(&fixture.out("cy"))["counts"]["messages"], 0);

    // Not without the audit log.
    fs::write(fixture.data().join("audit.log"), "somebody changed this\n").unwrap();
    refused("new", &["--person", ANA], "nothing was exported");
}

#[test]
fn a_damaged_file_is_named_and_the_rest_is_there() {
    let fixture = Fixture::new("d");
    let plan = sha256(b"the whole plan");
    fs::write(fixture.data().join("files").join(&plan[..2]).join(&plan), "the whole plam").unwrap();
    let told = fixture.export("ana", &["--person", ANA]).unwrap_err();
    assert!(told.contains("1 uploaded files are damaged"), "{told}");
    let out = fixture.out("ana");
    let files = checked(&out);
    assert!(files.iter().all(|file| fs::read(out.join(file)).unwrap() != b"the whole plam"));
    assert_eq!(manifest(&out)["damaged_files"].as_array().unwrap().len(), 1);
    let messages = lines(&out, "messages.jsonl");
    let carries = messages.iter().find(|line| line["text"] == "see the plan").unwrap();
    assert!(carries["files"][0]["path"].is_null() && carries["files"][0]["name"] == PLAN);
    assert!(files.iter().any(|file| fs::read(out.join(file)).unwrap() == b"list of ana"));
}

#[test]
fn what_was_imported_is_there_for_somebody_who_never_was() {
    const OLD: &str = "old@example.org";
    let fixture = Fixture::new("i");
    let bundle = fixture.out("bundle");
    fs::create_dir_all(bundle.join("files")).unwrap();
    fs::write(bundle.join("files").join("map"), "the old map").unwrap();
    let sum = sha256(b"the old map");
    let files = json!([
        {"name": "map.txt", "size": 11, "sha256": sum, "path": "map"},
        {"name": "lost.txt", "size": 4, "sha256": sum},
    ]);
    let message = |key: &str, author: &str, text: &str, deleted: bool, files: &Value| {
        json!({"room": "r", "key": key, "author": author, "sent_ms": FIRST - DAY, "text": text, "reply_to": null, "edited_ms": null,
            "deleted": deleted, "files": files})
    };
    let messages = [
        message("1", OLD, "from the old system", false, &files),
        message("2", ANA, "also from there", false, &json!([])),
        message("3", OLD, "", true, &json!([])),
    ];
    let rooms = json!([{"key": "r", "kind": "group", "name": "Old site", "members": [OLD, ANA]}]);
    let whole = json!({"format": "crewcraft-import/1", "source": "test", "rooms": rooms, "messages": messages});
    fs::write(bundle.join("bundle.json"), whole.to_string()).unwrap();
    // It exits as a failure, because one file is not there.
    let _ = server("import", &fixture.data(), &["--bundle", bundle.to_str().unwrap()]);

    fixture.export("old", &["--person", OLD, "--to", "2026-02-28"]).unwrap();
    let out = fixture.out("old");
    let there = checked(&out);
    assert_eq!(fixture.texts("old"), ["from the old system"]);
    let said = &lines(&out, "messages.jsonl")[0];
    assert_eq!(said["sent"], "2026-02-28T00:00:00Z");
    let map = said["files"][0]["path"].as_str().unwrap();
    assert!(there.contains(map) && fs::read(out.join(map)).unwrap() == b"the old map");
    assert!(said["files"][1]["name"] == "lost.txt" && said["files"][1]["path"].is_null());
    let room = &manifest(&out)["rooms"][0];
    assert_eq!((&room["kind"], room["deleted_in_room"].as_array().unwrap().len()), (&"imported archive".into(), 1));
    let members = room["members_now"].as_array().unwrap();
    assert!(members.iter().all(|member| member["address"].as_str().unwrap().contains('@')), "only people: {members:?}");
}
