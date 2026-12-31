//! T637: `joining-link` makes, describes and ends the organization's link, with the server stopped and with it running.
//! Unix.
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crewcraft_enroll::{InvitationLink, SignInWay};
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;

const IDENTITY: &str = "[identity]\nsource = \"oidc\"\nissuer = \"https://id.example.org/application/o/chat/\"\nclient-id = \"chat\"\n";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Serving(Child);

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn server(data: &Path, args: &[&str]) -> Output {
    let program = env!("CARGO_BIN_EXE_crewcraft-server");
    Command::new(program).arg("joining-link").arg(data).args(args).stdin(Stdio::null()).output().unwrap()
}

fn says(data: &Path, args: &[&str]) -> String {
    let output = server(data, args);
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

fn refused(data: &Path, args: &[&str], why: &str) {
    let output = server(data, args);
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success() && said.contains(why), "{args:?}: {said}");
}

#[test]
fn the_link_is_made_described_and_ended() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    // Short: a Unix socket path has a small length limit.
    let dir = Scratch(std::env::temp_dir().join(format!("cc637{}-{}", std::process::id(), now.subsec_nanos())));
    fs::create_dir_all(&dir.0).unwrap();
    let data = dir.0.join("data");
    let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen: format!("127.0.0.1:{}", port::free_port()).parse().unwrap() };
    drop(server_install::create(&data, &config, u64::try_from(now.as_millis()).unwrap()).unwrap());
    let file = |name: &str| dir.0.join(name).to_str().unwrap().to_owned();

    // Without a provider nobody would say who somebody is.
    refused(&data, &["make", "example.org", "--invitation-file", &file("no.txt")], "identity provider");
    assert!(!dir.0.join("no.txt").exists());
    fs::write(data.join("identity.toml"), IDENTITY).unwrap();

    let mut serving = None;
    for name in ["stopped", "running"] {
        if name == "running" {
            let program = env!("CARGO_BIN_EXE_crewcraft-server");
            let mut child = Command::new(program).arg("serve").arg(&data).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap();
            let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
            assert!(lines.by_ref().any(|line| line.unwrap().starts_with("CrewCraft listening on")));
            serving = Some((Serving(child), lines));
        }
        let link = file(name);
        assert!(says(&data, &["show"]).contains("no joining link"), "{name}");
        refused(&data, &["make", "ana@example.org", "--invitation-file", &link], "after the @");
        refused(&data, &["make", "--invitation-file", &link], "whose addresses");
        refused(&data, &["make", "example.org", "--days", "1000", "--invitation-file", &link], "days");
        says(&data, &["make", "example.org", "@Example.net", "--days", "5", "--invitation-file", &link]);

        let text = fs::read_to_string(&link).unwrap();
        let line = text.lines().find(|line| line.starts_with("crewcraft://")).unwrap();
        assert_eq!(InvitationLink::parse(line).unwrap().signin(), Some(SignInWay::Organization));
        let shown = says(&data, &["show"]);
        assert!(shown.contains("example.org, example.net") && !text.lines().any(|line| shown.contains(line)), "{shown}");

        assert!(says(&data, &["end"]).contains("no longer works"));
        assert!(says(&data, &["end"]).contains("was no joining link"));
    }
    drop(serving);
    let audit = Command::new(env!("CARGO_BIN_EXE_crewcraft-server")).arg("audit").arg(&data).output().unwrap();
    let audit = String::from_utf8(audit.stdout).unwrap();
    for entry in ["joining.make", "joining.end"] {
        assert_eq!(audit.matches(entry).count(), 2, "{audit}");
    }
}
