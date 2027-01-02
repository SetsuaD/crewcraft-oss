//! T599: a new AppImage, or on macOS the app of a disk image, takes the place of the one that runs, and starts when the app
//! has ended and not before. The programs are small shell scripts that write down how they were started; the helper is the real program. A package that changed since
//! it was checked changes nothing.
#![cfg(any(target_os = "linux", target_os = "macos"))]
#![allow(clippy::unwrap_used)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crewcraft::app_install::{AFTER_UPDATE, Program, not_updated};
use crewcraft::app_package::{FOLDER, Package};
use crewcraft_update::{Artifact, Kind};
use sha2::{Digest, Sha256};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t599-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A program that adds a line with its arguments to `log`, and waits for the end of its input when it is the helper.
fn image(name: &str, log: &Path) -> String {
    format!("#!/bin/sh\necho {name} \"$1\" >> '{}'\nif [ \"$1\" = {AFTER_UPDATE} ]; then cat; echo ended >> '{}'; fi\n", log.display(), log.display())
}

fn package(path: PathBuf, bytes: &[u8]) -> Package {
    fs::write(&path, bytes).unwrap();
    let artifact = Artifact {
        name: "app".into(),
        kind: Kind::Desktop,
        platform: "linux-x64".into(),
        file: "app".into(),
        size: bytes.len() as u64,
        sha256: Sha256::digest(bytes).into(),
    };
    Package { version: "2026.12.9".into(), path, artifact }
}

#[track_caller]
fn wait_for(log: &Path, want: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(log).unwrap_or_default().contains(want) {
        assert!(Instant::now() < deadline, "no {want:?} in {:?}", fs::read_to_string(log));
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn an_appimage_is_replaced_and_its_helper_waits_for_the_app_to_end() {
    let scratch = Scratch::new("image");
    let (running, log) = (scratch.0.join("CrewCraft.AppImage"), scratch.0.join("log"));
    fs::write(&running, image("old", &log)).unwrap();
    let folder = scratch.0.join("package");
    fs::create_dir(&folder).unwrap();
    let new = package(folder.join("new"), image("new", &log).as_bytes());

    // Changed since it was checked: the app stays as it is, and nothing is left next to it.
    let program = Program::AppImage(running.clone());
    fs::write(&new.path, image("bad", &log)).unwrap();
    assert!(program.update(&new).is_err());
    assert_eq!(fs::read_to_string(&running).unwrap(), image("old", &log));
    fs::write(&new.path, image("new", &log)).unwrap();

    let waits = program.update(&new).unwrap();
    assert_eq!(fs::read_to_string(&running).unwrap(), image("new", &log));
    assert_ne!(fs::metadata(&running).unwrap().permissions().mode() & 0o100, 0);
    let mut names: Vec<_> = fs::read_dir(&scratch.0).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    names.retain(|name| name != "log");
    names.sort();
    assert_eq!(names, ["CrewCraft.AppImage", "package"]);
    wait_for(&log, "new after-update");
    thread::sleep(Duration::from_millis(100));
    assert!(!fs::read_to_string(&log).unwrap().contains("ended"));
    drop(waits);
    wait_for(&log, "ended");
}

#[cfg(target_os = "macos")]
#[test]
fn an_app_folder_is_replaced_by_the_one_in_the_disk_image() {
    let scratch = Scratch::new("bundle");
    let log = scratch.0.join("log");
    let inside = Path::new("Contents/MacOS/crewcraft");
    let app = |folder: &Path, name: &str| {
        let bundle = folder.join("CrewCraft.app");
        let program = bundle.join(inside);
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, image(name, &log)).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        bundle
    };
    let (home, staging, folder) = (scratch.0.join("home"), scratch.0.join("staging"), scratch.0.join("package"));
    let bundle = app(&home, "old");
    app(&staging, "new");
    fs::create_dir(&folder).unwrap();
    let made = scratch.0.join("made.dmg");
    let hdiutil = |what: &[&str]| Command::new("hdiutil").args(what).arg(&made).status().unwrap().success();
    assert!(hdiutil(&["create", "-quiet", "-srcfolder", staging.to_str().unwrap()]));
    let program = Program::Bundle(bundle.clone(), inside.to_owned());
    let only = |home: &Path| fs::read_dir(home).unwrap().count() == 1;

    // Not a disk image: the app is as it was.
    assert!(program.update(&package(folder.join("bad.dmg"), b"not a disk image")).is_err());
    assert!(fs::read_to_string(bundle.join(inside)).unwrap() == image("old", &log) && only(&home));

    let waits = program.update(&package(folder.join("new.dmg"), &fs::read(&made).unwrap())).unwrap();
    assert!(fs::read_to_string(bundle.join(inside)).unwrap() == image("new", &log) && only(&home));
    assert_eq!(fs::read_dir(folder.join("image")).unwrap().count(), 0, "the disk image is still there");
    wait_for(&log, "new after-update");
    drop(waits);
    wait_for(&log, "ended");
}

#[test]
fn the_helper_starts_the_program_when_its_input_ends_and_says_why_an_installer_did_not_do_it() {
    let scratch = Scratch::new("helper");
    let (program, log) = (scratch.0.join("app"), scratch.0.join("log"));
    fs::write(&program, image("started", &log)).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let helper = |package: Option<&Path>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_crewcraft"));
        command.arg(AFTER_UPDATE).arg(&program).args(package).stdin(Stdio::piped()).spawn().unwrap()
    };
    let mut waiting = helper(None);
    thread::sleep(Duration::from_millis(200));
    assert!(waiting.try_wait().unwrap().is_none() && !log.exists());
    drop(waiting.stdin.take());
    assert!(waiting.wait().unwrap().success());
    // Without a word: as a person starts it.
    wait_for(&log, "started \n");

    // What an AppImage hands on to the helper goes no further.
    #[cfg(target_os = "linux")]
    {
        fs::write(&program, format!("#!/bin/sh\nif [ -e /proc/$$/fd/5 ]; then echo handed; fi >> '{0}'\necho over >> '{0}'\n", log.display()))
            .unwrap();
        let mut handing = Command::new("/bin/sh");
        handing.args(["-c", "exec 5</dev/null; exec \"$0\" \"$@\"", env!("CARGO_BIN_EXE_crewcraft"), AFTER_UPDATE]).arg(&program);
        assert!(handing.stdin(Stdio::null()).status().unwrap().success());
        wait_for(&log, "over");
        assert!(!fs::read_to_string(&log).unwrap().contains("handed"));
        fs::write(&program, image("started", &log)).unwrap();
    }

    // There is no Windows installer here: the program is started all the same, and the next start says it once.
    fs::remove_file(&log).unwrap();
    let version = scratch.0.join(FOLDER).join("2026.12.9");
    fs::create_dir_all(&version).unwrap();
    assert_eq!(not_updated(&scratch.0), None);
    helper(Some(&version.join("app.msi"))).wait_with_output().unwrap();
    wait_for(&log, "started");
    assert!(not_updated(&scratch.0).is_some_and(|why| why.contains("not updated")));
    assert_eq!(not_updated(&scratch.0), None);
}
