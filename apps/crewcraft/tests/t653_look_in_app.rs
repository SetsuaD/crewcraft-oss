//! T653: the app looks as the organization wants it: what the server gave is kept for the next start, goes behind what the
//! computer's own files and the person say, and a name or theme that cannot be used is left out. Files in a scratch folder.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft::app::{APPEARANCE_FILE, DesktopApp, load_appearance};
use crewcraft::look_file::{LOOK_FILE, arrived, keep, load};
use crewcraft_desktop_ui::appearance::{Appearance, Choice, Mode};
use crewcraft_desktop_ui::{Update, Window, fonts};
use crewcraft_proto::server_look::{Colors, ServerLook};
use crewcraft_theme::BUILTIN;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use sha2::{Digest, Sha256};

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("crewcraft-t653-{tag}-{}", std::process::id()));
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

fn given() -> ServerLook {
    let theme = BUILTIN[0].1.replacen("id = \"crewcraft\"", "id = \"example-org\"", 1);
    ServerLook {
        colors: Colors::Dark,
        organization: Some("Example Org".into()),
        theme: Some("example-org".into()),
        themes: vec![theme.into_bytes()],
        logo: None,
    }
}

fn id(look: &Appearance) -> &str {
    &look.theme.as_ref().unwrap().id
}

#[test]
fn the_next_start_looks_like_it_and_the_computers_own_settings_go_before_it() {
    let dir = Scratch::new("start");
    assert_eq!(load(&dir.0), ServerLook::default());
    keep(&dir.0, &given()).unwrap();
    assert_eq!(load(&dir.0), given());
    let (look, problems) = load_appearance(Some(&dir.0));
    assert_eq!((id(&look), look.mode, look.title(), problems.len()), ("example-org", Mode::Dark, "Example Org", 0));
    let context = egui::Context::default();
    let _app = DesktopApp::with_data_dir(&context, Box::new(|_: &str| Err("not here".to_owned())), Some(dir.0.clone()));
    assert_eq!(context.theme(), egui::Theme::Dark);

    fs::write(dir.0.join(APPEARANCE_FILE), "[appearance]\nmode = \"light\"\n").unwrap();
    let (look, _) = load_appearance(Some(&dir.0));
    assert_eq!((id(&look), look.mode, look.title()), ("crewcraft", Mode::Light, "CrewCraft"));
    assert!(look.themes.iter().any(|theme| theme.id == "example-org"), "it can still be chosen");

    // A file that was damaged says nothing, nor does what arrives with another hash than the server gave.
    let bytes = fs::read(dir.0.join(LOOK_FILE)).unwrap();
    assert_eq!(arrived(&Sha256::digest(&bytes).into(), &bytes), Some(given()));
    assert_eq!(arrived(&[7; 32], &bytes), None);
    fs::write(dir.0.join(LOOK_FILE), &bytes[..bytes.len() - 1]).unwrap();
    assert_eq!(load(&dir.0), ServerLook::default());
}

#[test]
fn what_cannot_be_used_is_left_out() {
    let odd = ServerLook { organization: Some("Line\nbreak".into()), themes: vec![b"[theme]\n".to_vec()], ..given() };
    let (look, problems) = Appearance::resolve_with(None, None, &odd);
    assert_eq!((id(&look), look.title()), ("crewcraft", "CrewCraft"));
    assert!(problems.iter().any(|problem| problem.contains("your organization")), "{problems:?}");
}

#[test]
fn a_new_look_shows_at_once_and_what_the_person_chose_stays() {
    for (mode, theme) in [(None, egui::Theme::Light), (Some(Mode::Dark), egui::Theme::Dark)] {
        let mut window = Window::new();
        window.offer_colors(Appearance::default(), Choice { mode, ..Choice::default() });
        window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["plans".into()] });
        let mut h = Harness::builder()
            .with_size([1000.0, 700.0])
            .with_context_setup(|ctx| ctx.set_fonts(fonts()))
            .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
        h.run();
        assert!(h.query_by_label_contains("Example Org").is_none());
        let context = h.ctx.clone();
        let (look, _) = Appearance::resolve_with(None, None, &ServerLook { colors: Colors::Light, ..given() });
        h.state_mut().give_look(&context, look);
        h.run();
        assert!(h.query_all_by_label_contains("Example Org").next().is_some());
        assert_eq!(h.ctx.theme(), theme);
        assert_eq!(h.state_mut().take_colors(), None, "the person chose nothing now");
    }
}
