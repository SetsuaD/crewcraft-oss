//! T435: text kept from an earlier run of the app is back in the message box and marked in the room list, unless the
//! person has written something since. Driven headless through egui's accessibility tree.
#![allow(clippy::unwrap_used)]

use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::Event;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn written(h: &Harness<'_, Window>) -> String {
    h.get_by_role_and_label(Role::MultilineTextInput, "Message").accesskit_node().value().unwrap_or_default()
}

fn chat() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([1100.0, 760.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["general".into(), "plans".into()] });
    h
}

fn kept() -> Update {
    Update::Drafts(vec![("general".into(), "half a thought".into()), ("plans".into(), "bring the keys".into())])
}

#[test]
fn kept_text_is_back_where_it_was_written() {
    let mut h = chat();
    h.state_mut().apply(kept());
    settle(&mut h);
    assert_eq!(written(&h), "half a thought");
    assert_eq!(h.state().unsent_changes(), 0, "there is nothing new to keep");
    h.get_by_role_and_label(Role::Button, "plans  draft").click();
    settle(&mut h);
    assert_eq!(written(&h), "bring the keys");
}

/// A session resumed after a lost connection brings the kept text again.
#[test]
fn kept_text_does_not_replace_what_was_written_since() {
    let mut h = chat();
    settle(&mut h);
    h.get_by_role_and_label(Role::MultilineTextInput, "Message").focus();
    settle(&mut h);
    h.event(Event::Text("a newer thought".into()));
    settle(&mut h);
    h.state_mut().apply(kept());
    settle(&mut h);
    assert_eq!(written(&h), "a newer thought");
}
