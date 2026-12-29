//! T444: the app keeps the quiet hours chosen in the window in `quiet.toml`, reads them at its next start, takes a file
//! written by hand, and says so when it cannot use or write one. Files in a scratch folder.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use crewcraft::quiet_file::{QUIET_FILE, keep, start};
use crewcraft_desktop_ui::quiet::QuietTimes;
use crewcraft_desktop_ui::{Clock, Update, Window, fonts};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const NOON: u64 = 1_800_014_400_000;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("crewcraft-t444-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The window of an app that starts with its data in `dir`, signed in, and what it says of the file.
fn app(dir: &Path) -> (Harness<'static, Window>, Result<(), String>) {
    let mut window = Window::new();
    window.set_clock(Clock { now_ms: || NOON, offset_seconds: |_| 0 });
    let said = start(&mut window, dir);
    window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["general".into()] });
    let mut h = Harness::builder()
        .with_size([1100.0, 760.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.run();
    (h, said)
}

fn pause(h: &mut Harness<'_, Window>) {
    for label in ["Quiet", "Pause for 1 hour"] {
        h.get_by_label(label).click();
        h.run();
        h.run();
    }
}

#[test]
fn what_is_chosen_is_there_at_the_next_start() {
    let dir = Scratch::new("kept");
    let (mut h, said) = app(&dir.0);
    assert_eq!(said, Ok(()));
    assert_eq!(keep(h.state_mut(), &dir.0), Ok(()));
    assert!(!dir.0.join(QUIET_FILE).exists(), "nothing was chosen");
    pause(&mut h);
    assert_eq!(keep(h.state_mut(), &dir.0), Ok(()));
    let (h, said) = app(&dir.0);
    assert_eq!(said, Ok(()));
    assert!(h.query_by_label("Quiet: on").is_some());
    let kept = QuietTimes::from_file(&fs::read_to_string(dir.0.join(QUIET_FILE)).unwrap()).unwrap();
    assert_eq!(kept, QuietTimes { paused_until: NOON + 3_600_000, ..QuietTimes::default() });
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1, "nothing else is left behind");
}

#[test]
fn a_file_written_by_hand_is_used_and_a_wrong_one_is_said() {
    let dir = Scratch::new("hand");
    let write = |text: &str| fs::write(dir.0.join(QUIET_FILE), text).unwrap();
    write("[quiet-hours]\non = \"yes\"\nfrom = \"11:00\"\nto = \"13:00\"\n");
    assert!(app(&dir.0).0.query_by_label("Quiet: on").is_some());
    write("[quiet-hours]\non = \"yes\"\nfrom = \"noon\"\n");
    let (h, said) = app(&dir.0);
    let said = said.unwrap_err();
    assert!(said.contains(QUIET_FILE) && said.contains("quiet hours are off"), "{said}");
    assert!(h.query_by_label("Quiet").is_some(), "off, and still offered");
    write(&"#".repeat(100_000));
    assert!(app(&dir.0).1.unwrap_err().contains("at most 4096 bytes"));
    fs::remove_file(dir.0.join(QUIET_FILE)).unwrap();
    fs::create_dir(dir.0.join(QUIET_FILE)).unwrap();
    assert!(app(&dir.0).1.is_err());
}

#[test]
fn times_that_cannot_be_saved_hold_and_are_said_to() {
    let dir = Scratch::new("lost");
    let (mut h, _) = app(&dir.0);
    pause(&mut h);
    let said = keep(h.state_mut(), &dir.0.join("gone")).unwrap_err();
    assert!(said.contains("could not be saved"), "{said}");
    assert!(h.query_by_label("Quiet: on").is_some());
}
