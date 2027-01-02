//! T656: the operator's commands for what people may do, against the real server program, running and stopped. Unix (the commands
//! reach a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc656{name}{}", std::process::id()));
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

/// A stopped server with Ana, in the group "leads", and Bo, in the group "temps".
fn install(dir: &Path) -> PathBuf {
    let data = dir.join("data");
    let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen: format!("127.0.0.1:{}", port::free_port()).parse().unwrap() };
    drop(server_install::create(&data, &config, wall_ms()).unwrap());
    for (person, group) in [(ANA, "leads"), (BO, "temps")] {
        server("person-add", &data, &[person]).unwrap();
        server("group-add", &data, &[group, person]).unwrap();
    }
    data
}

#[test]
fn the_operator_sets_what_people_may_do_and_sees_why() {
    let scratch = Scratch::new("r");
    let data = install(&scratch.0);
    let run = |command: &str, args: &[&str]| server(command, &data, args);
    let rule_of = |what: &str| {
        let shown = run("rules", &[]).unwrap();
        shown.lines().find_map(|line| line.strip_prefix(&format!("{what}\t"))).unwrap().to_owned()
    };
    assert_eq!(rule_of("create-rooms"), "everybody");
    for running in [false, true] {
        let _serving = running.then(|| Serving::start(&data));
        run("rule", &["create-rooms", "only", "leads"]).unwrap();
        assert!(run("rule", &["create-rooms", "only", "leads"]).unwrap().contains("as before"));
        run("rule", &["send-files", "except", "temps,", "leads"]).unwrap();
        assert_eq!((rule_of("create-rooms").as_str(), rule_of("send-files").as_str()), ("only leads", "except leads,temps"));
        let about = |person| run("rules", &[person]).unwrap();
        assert!(about(ANA).contains("create-rooms\tyes\tonly leads\n"), "{}", about(ANA));
        assert!(about(BO).contains("create-rooms\tno\tonly leads\n"), "{}", about(BO));
        for (args, why) in [
            (&["create-rooms", "only", "nobodies"][..], "no group nobodies"),
            (&["dance", "nobody"], "send-files"),
            (&["create-rooms", "only"], "say for whom"),
        ] {
            let told = run("rule", args).unwrap_err();
            assert!(told.contains(why), "{told}");
        }
        for what in ["create-rooms", "send-files"] {
            run("rule", &[what, "everybody"]).unwrap();
        }
    }
    let audit = crewcraft_server::audit_file::read(&data).unwrap();
    let rules: Vec<String> = audit.into_iter().map(|entry| entry.action).filter(|action| action.starts_with("rule.")).collect();
    let once = [
        "rule.set create-rooms only leads",
        "rule.set send-files except leads,temps",
        "rule.set create-rooms everybody",
        "rule.set send-files everybody",
    ];
    assert_eq!(rules, [once, once].concat());
}
