//! T599: the window when the app got its newer version itself: nothing while it comes, unless the person needs it to go on,
//! and then one button that installs it, which never ends a call and says first what would be lost. Driven headless through
//! egui's accessibility tree, on a desktop's and a phone's window.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, AppPackage, NewerApp, Update, Window, fonts};
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const DESKTOP: [f32; 2] = [1100.0, 700.0];
const PHONE: [f32; 2] = [390.0, 800.0];
const LINK: &str = "https://example.org/crewcraft";
const ROOM: &str = "general";
const RESTART: &str = "Restart and update";
const NEW: &str = "2026.12.26";

fn newer(required: bool) -> Update {
    Update::AppVersion(Some(NewerApp { current: "2026.12.1".into(), newest: NEW.into(), required, link: LINK.into() }))
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    h.run();
}

fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into()] });
    if size == PHONE {
        h.get_by_label(ROOM).click();
        h.run();
    }
    h.state_mut().take_actions();
    h
}

fn press(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press(key);
    h.run();
}

/// How often the window asked for the version to be installed.
fn installs(h: &mut Harness<'_, Window>) -> usize {
    h.state_mut().take_actions().iter().filter(|action| matches!(action, Action::InstallApp)).count()
}

fn says(h: &Harness<'_, Window>, part: &str) -> bool {
    h.query_by_label_contains(part).is_some()
}

const COMING: Update = Update::AppPackage(Some(AppPackage::Coming(40)));
const READY: Update = Update::AppPackage(Some(AppPackage::Ready));

#[test]
fn a_version_on_its_way_says_nothing_until_it_can_be_installed() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size);
        apply(&mut h, newer(false));
        apply(&mut h, COMING);
        assert!(!says(&h, NEW));
        assert_eq!(h.state().newer_version(), None);
        apply(&mut h, READY);
        assert!(says(&h, "is ready") && h.query_by_label("Update").is_none());
        assert_eq!(h.state().newer_version(), Some(NEW));
        h.get_by_label(RESTART).focus();
        press(&mut h, Key::Enter);
        assert_eq!(installs(&mut h), 1);
        // Once is enough, also from the tray's menu.
        h.state_mut().update_app();
        h.run();
        assert!(says(&h, "starts again") && h.query_by_label(RESTART).is_none() && h.query_by_label("Later").is_none());
        assert_eq!(installs(&mut h), 0);
        // It did not work: again.
        apply(&mut h, Update::Failed("CrewCraft could not be updated: no space".into()));
        h.get_by_label(RESTART);
        // Not now, and not a word more about this version, however often the app looks.
        h.get_by_label("Later").click();
        h.run();
        apply(&mut h, READY);
        assert!(!says(&h, NEW));
        // The tray's menu still has it.
        h.state_mut().update_app();
        assert_eq!(installs(&mut h), 1);
        // The server does not have the package after all: its page is offered, as before.
        let mut h = chat(size);
        apply(&mut h, newer(false));
        apply(&mut h, COMING);
        apply(&mut h, Update::AppPackage(None));
        assert!(says(&h, "is available"));
        h.get_by_label("Update");
    }
}

#[test]
fn why_it_was_not_updated_is_still_there_after_the_sign_in() {
    let mut h = chat(DESKTOP);
    apply(&mut h, Update::SignedOut);
    apply(&mut h, Update::NotUpdated("the installation was cancelled".into()));
    assert!(says(&h, "cancelled"));
    for told in [true, false] {
        apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into()] });
        assert_eq!(says(&h, "cancelled"), told);
        apply(&mut h, Update::SignedOut);
    }
}

#[test]
fn an_app_that_must_be_updated_says_how_far_it_is_and_then_installs_it() {
    let mut h = chat(DESKTOP);
    apply(&mut h, newer(true));
    apply(&mut h, COMING);
    assert!(h.state().must_update() && says(&h, "40%"));
    assert!(h.query_by_label("Update").is_none() && h.query_by_label(RESTART).is_none());
    apply(&mut h, READY);
    h.get_by_label(RESTART).click();
    h.run();
    assert_eq!(installs(&mut h), 1);
}

#[test]
fn it_never_ends_a_call_or_a_file_on_its_way() {
    let mut h = chat(DESKTOP);
    apply(&mut h, newer(false));
    apply(&mut h, READY);
    let on = Update::InCall { room: ROOM.into(), call: Some(7), reason: None };
    let off = Update::InCall { room: ROOM.into(), call: None, reason: None };
    let file = crewcraft_ui_model::Transfer { id: 1, name: "film.mp4".into(), saving: false, percent: Some(3) };
    for (busy, free) in [(on, off), (Update::Transfers(vec![file]), Update::Transfers(Vec::new()))] {
        apply(&mut h, busy);
        assert!(h.query_by_label(RESTART).is_none() && says(&h, "You can update when"));
        h.state_mut().update_app();
        assert_eq!(installs(&mut h), 0);
        apply(&mut h, free);
        h.get_by_label(RESTART);
    }
}

#[test]
fn what_would_be_lost_is_said_first() {
    let mut h = chat(DESKTOP);
    apply(&mut h, newer(false));
    apply(&mut h, READY);
    // Text in the message box is there again after the restart, so it is no reason to ask.
    h.get_by_label("Message").click();
    h.run();
    h.get_by_label("Message").type_text("half a thought");
    h.run();
    h.get_by_label(RESTART).click();
    h.run();
    assert_eq!(installs(&mut h), 1);

    // A change to a message is not kept.
    let mut h = chat(DESKTOP);
    let line = Line { cursor: 5, author: "ana@example.org".into(), html: "<p>my first try</p>".into(), edited: false };
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![Shown::Line(line)] });
    h.get_by_label("my first try").click();
    h.run();
    h.get_by_label("Edit").click();
    h.run();
    apply(&mut h, newer(false));
    apply(&mut h, READY);
    h.get_by_label(RESTART).focus();
    press(&mut h, Key::Enter);
    assert_eq!(installs(&mut h), 0);
    assert!(says(&h, "is lost if you go on"));
    h.get_by_label("Copy it").click();
    h.step();
    let copied =
        h.output().platform_output.commands.iter().any(|command| matches!(command, egui::OutputCommand::CopyText(text) if text == "my first try"));
    assert!(copied, "{:?}", h.output().platform_output.commands);
    // The same button goes on.
    h.get_by_label(RESTART).focus();
    press(&mut h, Key::Enter);
    assert_eq!(installs(&mut h), 1);
}
