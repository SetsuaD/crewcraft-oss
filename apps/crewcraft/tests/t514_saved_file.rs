//! T514: which saved files are opened, and what is handed to the system.
#![allow(clippy::unwrap_used)]

use std::io::ErrorKind;
use std::path::Path;

use crewcraft::saved_file::{View, opens, view};

#[test]
fn what_can_hold_a_program_is_not_opened() {
    for name in ["plan.pdf", "PLAN.PDF", "a.b.docx", "photo.jpeg", "note.txt", "call.mp4"] {
        assert!(opens(Path::new(name)), "{name}");
    }
    let refused = [
        "setup.exe",
        "plan.pdf.exe",
        "plan.pdf.",
        "plan.pdf ",
        "run.bat",
        "run.cmd",
        "a.ps1",
        "a.js",
        "a.vbs",
        "a.lnk",
        "a.url",
        "a.desktop",
        "a.app",
        "a.command",
        "a.sh",
        "a.html",
        "a.svg",
        "a.zip",
        "a.docm",
        "a.xlsm",
        "a.doc",
        "a.xls",
        "a.msi",
        "a.jar",
        "a.hta",
        "a.scr",
        "pdf",
        ".pdf",
        "",
    ];
    for name in refused {
        assert!(!opens(Path::new(name)), "{name:?}");
    }
}

#[test]
fn only_a_file_that_is_there_is_handed_to_the_system() {
    let folder = std::env::temp_dir().join(format!("crewcraft-t514-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("folder.pdf")).unwrap();
    let program = folder.join("setup.exe");
    std::fs::write(&program, "no program").unwrap();
    assert_eq!(view(&program, View::Open).unwrap_err().kind(), ErrorKind::InvalidInput);
    for gone in [folder.join("gone.pdf"), folder.join("folder.pdf"), Path::new("plan.pdf").to_owned(), Path::new("Cargo.toml").to_owned()] {
        for how in [View::Open, View::Folder] {
            assert_eq!(view(&gone, how).unwrap_err().kind(), ErrorKind::NotFound, "{}", gone.display());
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// The real call, with a program in place of the system's that writes down what it is given. It runs in a process of its
/// own, because it needs another `PATH`.
#[cfg(target_os = "linux")]
#[test]
fn the_system_gets_the_whole_path_as_one_word() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};
    let folder = std::env::temp_dir().join("crewcraft t514 $(whoami)");
    let (file, told) = (folder.join("a plan; echo 'x'.pdf"), folder.join("told"));
    if std::env::var_os("CREWCRAFT_T514").is_some() {
        for refused in [folder.clone(), "Cargo.toml".into()] {
            assert_eq!(view(&refused, View::Folder).unwrap_err().kind(), ErrorKind::NotFound, "there is a program to start here");
        }
        view(&file, View::Open).unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while !told.exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::rename(&told, folder.join("opened")).unwrap();
        view(&file, View::Folder).unwrap();
        while !told.exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        return;
    }
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(&file, "%PDF").unwrap();
    let program = folder.join("xdg-open");
    std::fs::write(&program, "#!/bin/sh\ncd \"${0%/*}\"; printf '%s|%s' \"$#\" \"$1\" > new; mv new told\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", folder.display());
    let run = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "the_system_gets_the_whole_path_as_one_word"])
        .env("CREWCRAFT_T514", "1")
        .env("PATH", path)
        .status()
        .unwrap();
    assert!(run.success());
    assert_eq!(std::fs::read_to_string(folder.join("opened")).unwrap(), format!("1|{}", file.display()));
    assert_eq!(std::fs::read_to_string(&told).unwrap(), format!("1|{}", folder.display()));
    std::fs::remove_dir_all(folder).unwrap();
}

/// The system and its programs read the mark from here.
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn a_saved_file_is_marked_as_received() {
    use crewcraft::saved_file::mark;
    let file = std::env::temp_dir().join(format!("crewcraft t514 {}.pdf", std::process::id()));
    std::fs::write(&file, "%PDF").unwrap();
    assert!(mark(&file));
    if cfg!(windows) {
        let stream = format!("{}:Zone.Identifier", file.display());
        assert!(std::fs::read_to_string(stream).unwrap().lines().any(|line| line == "ZoneId=3"));
    } else {
        let read = std::process::Command::new("/usr/bin/xattr").args(["-p", "com.apple.quarantine"]).arg(&file).output().unwrap();
        assert!(String::from_utf8_lossy(&read.stdout).contains("CrewCraft"));
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "%PDF", "the file itself stays as it was");
    std::fs::remove_file(file).unwrap();
}
