//! T499: CrewCraft started while it already runs hands over what it was opened with, and only the app that runs opens it;
//! an app that does not answer does not keep the person from a window of their own.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;
#[cfg(not(target_os = "macos"))]
use std::process::Command;
use std::sync::mpsc::channel;
use std::time::Duration;

use crewcraft::app::{DesktopApp, JOIN_TIMEOUT, join_from_link};
use crewcraft::second_start::{PATIENCE, Running, Start, start};

const LINK: &str = "crewcraft://open?server=chat.example.org:7443&room=general&message=71";
const SOON: Duration = Duration::from_millis(300);

/// A data folder that is not there yet, as before the first start.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("crewcraft-t499-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn first(started: Start) -> Running {
    let Start::First(running) = started else { panic!("{started:?}") };
    running
}

#[test]
fn a_later_start_is_opened_by_the_app_that_runs() {
    let dir = folder("later");
    let running = first(start(&dir, None, SOON));
    let (woken, wakes) = channel();
    let starts = running.later_starts(move || woken.send(()).unwrap());
    for opened_with in [Some(LINK), None] {
        assert!(matches!(start(&dir, opened_with, PATIENCE), Start::HandedOver));
        wakes.recv_timeout(PATIENCE).unwrap();
        assert_eq!(starts.try_iter().collect::<Vec<_>>(), [opened_with.unwrap_or_default()]);
    }
    // Another person's folder is another app.
    let other = folder("other");
    first(start(&other, Some(LINK), SOON));
    assert!(starts.try_iter().next().is_none());
    // Text of any length can be left there; only a link's length is read.
    fs::write(dir.join("opened-with"), "a".repeat(5_000)).unwrap();
    wakes.recv_timeout(PATIENCE).unwrap();
    assert_eq!(starts.try_iter().collect::<Vec<_>>(), [""]);
    fs::remove_dir_all(dir).unwrap();
    fs::remove_dir_all(other).unwrap();
}

#[test]
fn an_app_that_does_not_answer_or_ended_stops_nobody() {
    let dir = folder("silent");
    let running = first(start(&dir, None, SOON));
    assert!(matches!(start(&dir, Some(LINK), SOON), Start::Unknown));
    assert!(!dir.join("opened-with").exists(), "it is taken back, or it would open twice");
    // It crashed with something left there: the next start is the first again, and opens only what it was opened with.
    fs::write(dir.join("opened-with"), LINK).unwrap();
    drop(running);
    let next = first(start(&dir, None, SOON));
    assert!(!dir.join("opened-with").exists());
    let kept = next.clone();
    drop(next);
    assert!(matches!(start(&dir, None, SOON), Start::Unknown), "a clone still runs");
    drop(kept);
    first(start(&dir, None, SOON));
    // Where there can be no folder, the app opens as before.
    assert!(matches!(start(&dir.join("running"), None, SOON), Start::Unknown));
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(not(target_os = "macos"))]
#[test]
fn the_program_itself_hands_a_link_over_and_opens_no_window() {
    let home = folder("program");
    let dir = home.join(if cfg!(windows) { "CrewCraft" } else { "crewcraft" });
    let running = first(start(&dir, None, SOON));
    let starts = running.later_starts(|| {});
    for opened_with in [Some(LINK), None] {
        let mut second = Command::new(env!("CARGO_BIN_EXE_crewcraft"));
        let ended = second.args(opened_with).env("XDG_DATA_HOME", &home).env("APPDATA", &home).status().unwrap();
        assert!(ended.success(), "{ended}");
        assert_eq!(starts.recv_timeout(PATIENCE).unwrap(), opened_with.unwrap_or_default());
    }
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[test]
fn nobody_else_on_the_computer_reads_or_leaves_anything_there() {
    use std::os::unix::fs::PermissionsExt;
    let dir = folder("private");
    let running = first(start(&dir, None, SOON));
    assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o077, 0);
    drop(running);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_app_takes_links_to_places_and_invitations_and_nothing_else() {
    let dir = folder("app");
    let mut app = DesktopApp::with_data_dir(&eframe::egui::Context::default(), join_from_link(JOIN_TIMEOUT), Some(dir.clone()));
    assert!(app.open_link(LINK) && app.open_link(&format!("{LINK}\n")));
    for other in ["", "https://example.org", "crewcraft://", "crewcraft://enroll?server=chat.example.org:1", "crewcraft://open?room=a"] {
        assert!(!app.open_link(other), "{other}");
    }
    let _ = fs::remove_dir_all(dir);
}
