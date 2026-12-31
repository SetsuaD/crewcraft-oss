//! T413b: the window when the server has a newer version of the app: the full-screen gate that takes the chat's place
//! when this version is no longer accepted, and the line above the chat when it still is. Driven headless through
//! egui's accessibility tree, on a desktop's and a phone's window.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, NewerApp, Screen, Update, Window, fonts};
use egui::Key;
use egui::accesskit::Live;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const DESKTOP: [f32; 2] = [1100.0, 700.0];
const PHONE: [f32; 2] = [390.0, 800.0];
const LINK: &str = "https://example.org/crewcraft";
const ROOM: &str = "general";
const HEADING: &str = "Update CrewCraft";
const UNSENT: &str = "Copy unsent text";

fn newer(required: bool, newest: &str) -> Update {
    Update::AppVersion(Some(NewerApp { current: "2026.12.1".into(), newest: newest.into(), required, link: LINK.into() }))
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

/// The pages the window asked to open.
fn opened(h: &mut Harness<'_, Window>) -> Vec<String> {
    let links = h.state_mut().take_actions().into_iter().filter_map(|action| match action {
        Action::GetApp { link } => Some(link),
        _ => None,
    });
    links.collect()
}

fn says(h: &Harness<'_, Window>, part: &str) -> bool {
    h.query_by_label_contains(part).is_some()
}

#[test]
fn a_version_the_server_no_longer_accepts_shows_only_how_to_update() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size);
        h.get_by_label("Message").click();
        h.run();
        h.get_by_label("Message").type_text("half a thought");
        h.run();

        apply(&mut h, newer(true, "2026.12.26"));
        assert!(h.state().must_update());
        // It is said to a screen reader, and says why, which version this is and which one is needed.
        assert_eq!(h.get_by_label(HEADING).accesskit_node().live(), Live::Polite);
        assert!(says(&h, "2026.12.1,") && says(&h, "2026.12.26"));
        // Nothing of the chat is left to use.
        for gone in ["Message", ROOM, "Send", "Sign out"] {
            assert!(h.query_by_label(gone).is_none(), "{gone:?} is still there");
        }
        // The first Tab reaches Update, and it opens the page once for each press.
        press(&mut h, Key::Tab);
        assert!(h.get_by_label("Update").is_focused());
        press(&mut h, Key::Enter);
        assert_eq!(opened(&mut h), [LINK]);
        assert!(says(&h, "The page to get it opens"));
        h.run();
        assert!(opened(&mut h).is_empty());
        // A page that did not open is not said to have opened.
        apply(&mut h, Update::Failed("The page could not be opened.".into()));
        assert!(says(&h, "could not be opened") && !says(&h, "The page to get it opens"));

        // What was typed and not sent can be taken along.
        press(&mut h, Key::Tab);
        assert!(h.get_by_label(UNSENT).is_focused());
        press(&mut h, Key::Enter);
        assert!(h.query_by_label("Copied.").is_some());

        // The server accepts this version again: the chat is back, with the text where it was.
        apply(&mut h, Update::AppVersion(None));
        assert!(!h.state().must_update());
        assert_eq!(h.get_by_label("Message").value().as_deref(), Some("half a thought"));
    }
}

#[test]
fn the_copied_text_is_every_draft_that_was_not_sent() {
    let mut h = chat(DESKTOP);
    apply(&mut h, newer(true, "2026.12.26"));
    assert!(h.query_by_label(UNSENT).is_none(), "nothing was typed");
    apply(&mut h, Update::AppVersion(None));
    h.get_by_label("Message").click();
    h.run();
    h.get_by_label("Message").type_text("half a thought");
    h.run();
    apply(&mut h, newer(true, "2026.12.26"));
    h.get_by_label(UNSENT).click();
    h.step();
    let copied =
        h.output().platform_output.commands.iter().any(|command| matches!(command, egui::OutputCommand::CopyText(text) if text == "half a thought"));
    assert!(copied, "{:?}", h.output().platform_output.commands);
}

#[test]
fn a_call_is_not_interrupted() {
    let mut h = chat(DESKTOP);
    apply(&mut h, Update::InCall { room: ROOM.into(), call: Some(7), reason: None });
    apply(&mut h, newer(true, "2026.12.26"));
    assert!(!h.state().must_update());
    assert!(says(&h, "finish your call first"));
    assert!(h.query_by_label("Message").is_some());
    // It cannot be put off.
    assert!(h.query_by_label("Later").is_none());
    apply(&mut h, Update::InCall { room: ROOM.into(), call: None, reason: None });
    assert!(h.state().must_update());
    h.get_by_label(HEADING);
}

#[test]
fn files_on_their_way_are_not_interrupted() {
    let mut h = chat(PHONE);
    let file = crewcraft_ui_model::Transfer { id: 3, name: "plan.pdf".into(), saving: false, percent: Some(40) };
    apply(&mut h, Update::Transfers(vec![file]));
    apply(&mut h, newer(true, "2026.12.26"));
    assert!(!h.state().must_update());
    assert!(says(&h, "Your files get through first"));
    apply(&mut h, Update::Transfers(Vec::new()));
    assert!(h.state().must_update());
    h.get_by_label(HEADING);
}

#[test]
fn signed_out_the_sign_in_is_there_because_it_is_how_the_app_learns_more() {
    let mut h = chat(DESKTOP);
    apply(&mut h, newer(true, "2026.12.26"));
    apply(&mut h, Update::SignedOut);
    assert_eq!(h.state().screen(), Screen::SignIn);
    assert!(!h.state().must_update());
    assert!(h.query_by_label("Sign in").is_some() && h.query_by_label(HEADING).is_none());
}

#[test]
fn a_newer_version_nobody_has_to_have_is_one_line_that_can_be_put_off() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size);
        apply(&mut h, newer(false, "2026.12.26"));
        assert!(!h.state().must_update() && h.query_by_label("Message").is_some());
        let line = "CrewCraft 2026.12.26 is available. This is version 2026.12.1.";
        assert_eq!(h.get_by_label(line).accesskit_node().live(), Live::Polite);
        h.get_by_label("Update").click();
        h.run();
        assert_eq!(opened(&mut h), [LINK]);
        h.get_by_label("Later").click();
        h.run();
        assert!(!says(&h, "is available"));
        // The same answer again, as at the next connection, does not bring it back; a newer version does.
        apply(&mut h, newer(false, "2026.12.26"));
        assert!(!says(&h, "is available"));
        apply(&mut h, newer(false, "2026.12.27"));
        assert!(says(&h, "2026.12.27 is available"));
    }
}

#[test]
fn without_a_place_to_get_it_the_person_is_sent_to_their_administrator() {
    let mut h = chat(DESKTOP);
    for required in [true, false] {
        apply(&mut h, Update::AppVersion(Some(NewerApp { current: "1.0.0".into(), newest: "2.0.0".into(), required, link: String::new() })));
        assert!(h.query_by_label("Update").is_none());
        assert_eq!(says(&h, "Ask your administrator"), required);
    }
}
