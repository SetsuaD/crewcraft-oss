//! T471: the About dialog says which version this is and shows the licenses of the software in the app, on a phone, by
//! keyboard and before signing in.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::licenses::licenses;
use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::accesskit::Role;
use egui::{Context, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const WIDE: [f32; 2] = [1000.0, 700.0];
const PHONE: [f32; 2] = [360.0, 760.0];
const LINE: &str = "================================================================================";

/// As `cargo xtask` writes it; `xtask/tests/t471_licenses_read_back.rs` reads the real one.
fn list() -> String {
    let mut crates = String::new();
    for index in 0..60 {
        crates.push_str(&format!("crate-{index:02} 1.0.0\n    License: MIT. Text: 1.\n"));
    }
    format!(
        "Software by others in crewcraft\n{LINE}\n\nIt contains this.\n\n{crates}zebra 2.1.0\n    License: BSD-3-Clause AND MIT. Text: 1, 2.\n    \
         Source: https://example.org/zebra\n\n{LINE}\nText 1: crate-00 1.0.0, zebra 2.1.0\n{LINE}\n\nPermission is hereby granted.\n\n{LINE}\n\
         Text 2: zebra 2.1.0\n{LINE}\n\nRedistribution is permitted.\n"
    )
}

fn files(name: &str) -> Option<String> {
    match name {
        "NOTICE" => Some("CrewCraft, by its contributors.".to_owned()),
        "THIRD-PARTY-LICENSES.txt" => Some(list()),
        _ => None,
    }
}

fn app(size: [f32; 2], signed_in: bool, read: fn(&str) -> Option<String>) -> Harness<'static, Window> {
    let mut window = Window::new();
    window.offer_about("Version 2026.12.27".into(), Box::new(read));
    window.apply(Update::NeedsEnrollment);
    if signed_in {
        window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["plans".into()] });
    }
    let builder = Harness::builder().with_size(size).with_context_setup(|ctx: &Context| ctx.set_fonts(fonts()));
    let mut h = builder.build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    settle(&mut h);
    h
}

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn key(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press(key);
    settle(h);
}

fn press(h: &mut Harness<'_, Window>, name: &str) {
    h.get_by_role_and_label(Role::Button, name).click();
    settle(h);
}

fn focused(h: &Harness<'_, Window>, name: &str) -> bool {
    h.get_by_role_and_label(Role::Button, name).is_focused()
}

#[test]
fn a_phone_shows_the_version_and_a_license() {
    let mut h = app(PHONE, true, files);
    press(&mut h, "Account");
    press(&mut h, "About CrewCraft");
    h.get_by_label("Version 2026.12.27");
    h.get_by_label("CrewCraft: MIT OR Apache-2.0");
    h.get_by_label("Find a name").focus();
    settle(&mut h);
    h.get_by_role(Role::TextInput).type_text("ZEB");
    settle(&mut h);
    h.get_by_label("1 of 62 shown.");
    assert!(h.query_by_label_contains("crate-00").is_none());
    let row = h.get_by_role_and_label(Role::Button, "zebra 2.1.0: BSD-3-Clause AND MIT");
    assert!(row.rect().height() >= 44.0, "{}", row.rect().height());
    row.click();
    settle(&mut h);
    h.get_by_label("License: BSD-3-Clause AND MIT");
    h.get_by_label("Source: https://example.org/zebra\n\nPermission is hereby granted.\n\nRedistribution is permitted.");
    let screen = h.ctx.content_rect();
    assert!(screen.contains_rect(h.get_by_role_and_label(Role::Button, "Back to the list").rect()));
}

#[test]
fn the_keyboard_goes_there_and_back() {
    let mut h = app(WIDE, true, files);
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
    settle(&mut h);
    h.get_by_label("Room, person or command").type_text("open-source licenses");
    settle(&mut h);
    key(&mut h, Key::Enter);
    assert!(focused(&h, "Done"));
    key(&mut h, Key::Escape);
    assert!(h.query_by_label("Version 2026.12.27").is_none());

    h.get_by_role_and_label(Role::Button, "About").focus();
    settle(&mut h);
    key(&mut h, Key::Enter);
    assert!(focused(&h, "Done"));
    // The last of the list comes into view for the keyboard.
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    settle(&mut h);
    let last = "zebra 2.1.0: BSD-3-Clause AND MIT";
    assert!(focused(&h, last));
    let done = h.get_by_role_and_label(Role::Button, "Done").rect();
    assert!(h.get_by_role_and_label(Role::Button, last).rect().bottom() <= done.top());
    key(&mut h, Key::Enter);
    assert!(focused(&h, "Back to the list"));
    // Esc leaves the text first, then the dialog.
    key(&mut h, Key::Escape);
    assert!(focused(&h, last));
    key(&mut h, Key::Escape);
    assert!(h.query_by_label("Version 2026.12.27").is_none());
    assert!(focused(&h, "About"));
}

#[test]
fn it_is_there_before_signing_in_and_without_the_files() {
    for size in [WIDE, PHONE] {
        let mut h = app(size, false, |_| None);
        press(&mut h, "About CrewCraft");
        h.get_by_label("Version 2026.12.27");
        h.get_by_label("This copy came without its license files. Every package of CrewCraft has them.");
        press(&mut h, "Done");
        assert!(h.query_by_label("Version 2026.12.27").is_none());
        assert!(focused(&h, "About CrewCraft"));
        // Android's back button closes it too, and has nothing more to do on a form.
        press(&mut h, "About CrewCraft");
        key(&mut h, Key::BrowserBack);
        assert!(h.query_by_label("Version 2026.12.27").is_none());
    }
}

#[test]
fn a_file_that_reads_otherwise_is_shown_whole() {
    let odd = |name: &str| (name == "THIRD-PARTY-LICENSES.txt").then(|| list().replace("Text: 1, 2.", "Text: 1, 9."));
    let read = licenses(&odd);
    assert_eq!(read.len(), 1);
    assert!(read[0].text == odd("THIRD-PARTY-LICENSES.txt").unwrap());
    let other = |name: &str| (name == "THIRD-PARTY-LICENSES.txt").then(|| "Something else.".to_owned());
    assert_eq!(licenses(&other).iter().map(|license| license.text.as_str()).collect::<Vec<_>>(), ["Something else."]);
    assert!(licenses(&|_| None).is_empty());
}
