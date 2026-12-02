//! The release binaries print the version `cargo xtask` stamps them with, and the workspace's placeholder `0.0.0`
//! when they are built without it. Builds the real `crewcraft-server` twice, unstamped and stamped with the variable
//! `cargo xtask dist` sets, in a target folder of its own (the second build recompiles only the server), and runs
//! `crewcraft-server --version` from each.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use xtask::dist;
use xtask::version::{VERSION_ENV, Version};

/// Builds the server into `target_dir` (stamped with `stamp` when given) and returns the program's path.
fn build_server(root: &Path, target_dir: &Path, stamp: Option<&Version>) -> PathBuf {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from(env!("CARGO")));
    let mut command = Command::new(cargo);
    command
        .current_dir(root)
        .args(["build", "--locked", "--offline", "-p", "crewcraft-server", "--bin", "crewcraft-server"])
        .env("CARGO_TARGET_DIR", target_dir)
        .env_remove(VERSION_ENV);
    if let Some(version) = stamp {
        let (name, value) = dist::version_stamp(version);
        command.env(name, value);
    }
    let status = command.status().unwrap();
    assert!(status.success(), "cargo build of crewcraft-server failed ({status})");
    target_dir.join("debug").join(format!("crewcraft-server{}", std::env::consts::EXE_SUFFIX))
}

fn version_line(program: &Path) -> String {
    let output = Command::new(program).arg("--version").output().unwrap();
    assert!(output.status.success(), "{} --version failed", program.display());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_stamped_server_prints_the_date_version_and_an_unstamped_one_prints_the_placeholder() {
    let root = dist::workspace_root().unwrap();
    let target_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("version-stamp");

    let unstamped = version_line(&build_server(&root, &target_dir, None));
    assert!(unstamped.starts_with("crewcraft-server 0.0.0 (protocol "), "an unstamped build prints 0.0.0: {unstamped:?}");

    let date = Version::parse("2026.12.2").unwrap();
    let stamped = version_line(&build_server(&root, &target_dir, Some(&date)));
    assert!(stamped.starts_with("crewcraft-server 2026.12.2 (protocol "), "a stamped build prints its version: {stamped:?}");
    assert_ne!(stamped, unstamped);
}
