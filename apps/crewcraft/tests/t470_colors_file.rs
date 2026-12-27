//! T470: the app keeps the colors chosen in the window in `my-colors.toml`, apart from `appearance.toml`, and says so when it
//! cannot use the file. Files in a scratch folder.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft::app::{APPEARANCE_FILE, DesktopApp};
use crewcraft::colors_file::{COLORS_FILE, keep, load};
use crewcraft_desktop_ui::appearance::{Appearance, Choice, Mode};
use crewcraft_desktop_ui::{Update, Window, fonts};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("crewcraft-t470-{tag}-{}", std::process::id()));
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

#[test]
fn what_is_chosen_in_the_window_is_there_at_the_next_start() {
    let dir = Scratch::new("kept");
    assert_eq!(load(&dir.0), Ok(Choice::default()));
    let mut window = Window::new();
    window.offer_colors(Appearance::default(), Choice::default());
    assert_eq!(keep(&mut window, &dir.0), Ok(()));
    assert!(!dir.0.join(COLORS_FILE).exists(), "nothing was chosen");
    window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["plans".into()] });
    let mut h = Harness::builder()
        .with_size([1000.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    for name in ["Colors", "Dark", "High contrast"] {
        h.run();
        h.get_by_label(name).click();
        h.run();
    }
    assert_eq!(keep(h.state_mut(), &dir.0), Ok(()));
    assert_eq!(load(&dir.0), Ok(Choice { mode: Some(Mode::Dark), theme: Some("crewcraft-high-contrast".into()) }));
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1, "nothing else is left behind");

    // In a folder that is gone it is said, and the choice still holds in the window.
    h.get_by_label("Light").click();
    h.run();
    assert!(keep(h.state_mut(), &dir.0.join("gone")).unwrap_err().contains("until CrewCraft closes"));
}

#[test]
fn a_file_by_hand_may_choose_one_thing_and_a_wrong_one_is_said() {
    let dir = Scratch::new("hand");
    let write = |text: &str| fs::write(dir.0.join(COLORS_FILE), text).unwrap();
    write("[appearance]\nmode = \"light\"\n");
    assert_eq!(load(&dir.0), Ok(Choice { mode: Some(Mode::Light), theme: None }));
    for wrong in ["[appearance]\nmode = \"dim\"\n", "[appearance]\norganization = \"Example\"\n", "[colors]\n"] {
        write(wrong);
        assert!(load(&dir.0).unwrap_err().starts_with(COLORS_FILE), "{wrong}");
    }
    // A theme that is not there any more leaves the look as it is given.
    let gone = Choice { mode: Some(Mode::Dark), theme: Some("not-there".into()) };
    let look = Appearance::default().chosen(&gone);
    assert_eq!((look.mode, look.theme.unwrap().id), (Mode::Dark, "crewcraft".to_owned()));
    // Text that is no theme's id is not written back.
    assert_eq!(Choice::from_file(&Choice { theme: Some("a\"b\nc".into()), ..gone }.to_file()), Ok(Choice { mode: Some(Mode::Dark), theme: None }));
}

#[test]
fn the_app_starts_in_the_colors_the_person_chose_not_the_ones_given() {
    let dir = Scratch::new("start");
    let look = |mine: &str| {
        fs::write(dir.0.join(APPEARANCE_FILE), "[appearance]\nmode = \"light\"\norganization = \"Example\"\n").unwrap();
        fs::write(dir.0.join(COLORS_FILE), mine).unwrap();
        let context = eframe::egui::Context::default();
        let _app = DesktopApp::with_data_dir(&context, Box::new(|_: &str| Err("not here".to_owned())), Some(dir.0.clone()));
        context.theme()
    };
    assert_eq!(look(""), eframe::egui::Theme::Light);
    assert_eq!(look("[appearance]\nmode = \"dark\"\n"), eframe::egui::Theme::Dark);
}
