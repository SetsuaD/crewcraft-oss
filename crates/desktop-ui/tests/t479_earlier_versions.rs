//! T479 in the window: an edited message offers what it said before to its author and to whoever may delete it, in a dialog
//! that says so while it waits and when it cannot be read, and that gives the focus back.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_client_core::versions::EarlierVersion;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const ROOM: &str = "general";

fn line(cursor: u64, author: &str, html: &str) -> Shown {
    Shown::Line(Line { cursor, author: author.to_owned(), html: html.to_owned(), edited: true })
}

/// The room as the window has it, both messages edited, with whether the person may delete what others wrote there.
fn chat(may: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([900.0, 600.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec![ROOM.to_owned()] });
    h.state_mut().apply(Update::Snapshot {
        room: ROOM.to_owned(),
        shown: vec![line(5, ME, "<p>my first try</p>"), line(6, "bo@example.org", "<p>from Bo</p>")],
    });
    h.state_mut().apply(Update::Moderates { room: ROOM.to_owned(), may });
    h.state_mut().apply(Update::VersionsOffered(true));
    h.run();
    h.state_mut().take_actions();
    h
}

/// Select the message that says `words` (shown with "(edited)" after them).
fn select(h: &mut Harness<'static, Window>, words: &str) {
    h.get_by_label_contains(words).click();
    h.run();
}

fn told(h: &mut Harness<'static, Window>, target: u64, answer: Result<(Vec<EarlierVersion>, bool), String>) {
    h.state_mut().apply(Update::Versions { room: ROOM.to_owned(), target, answer });
    h.run();
}

fn version(until_ms: Option<u64>, html: &str) -> EarlierVersion {
    EarlierVersion { until_ms, html: html.to_owned() }
}

#[test]
fn it_is_offered_on_edited_messages_to_those_who_may_read_them() {
    let mut h = chat(false);
    select(&mut h, "from Bo");
    assert!(h.query_by_label("Earlier versions").is_none());
    select(&mut h, "my first try");
    h.get_by_label("Earlier versions");
    h.state_mut().apply(Update::Moderates { room: ROOM.to_owned(), may: true });
    select(&mut h, "from Bo");
    h.get_by_label("Earlier versions");

    let unedited = Shown::Line(Line { cursor: 5, author: ME.to_owned(), html: "<p>as sent</p>".to_owned(), edited: false });
    h.state_mut().apply(Update::Snapshot { room: ROOM.to_owned(), shown: vec![unedited] });
    h.run();
    select(&mut h, "as sent");
    assert!(h.query_by_label("Earlier versions").is_none());
}

#[test]
fn the_dialog_shows_them_and_gives_the_focus_back() {
    let mut h = chat(false);
    select(&mut h, "my first try");
    h.get_by_label("Earlier versions").focus();
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::ListVersions { room: ROOM.into(), target: 5 })]);
    h.get_by_label("Reading them…");
    assert!(h.get_by_label("Done").accesskit_node().is_focused());
    // What an earlier question was answered is not taken for this one's.
    told(&mut h, 6, Ok((vec![version(None, "<p>of another message</p>")], false)));
    h.get_by_label("Reading them…");
    let link = "<p>see <a href=\"https://example.org/plan\">the plan</a></p>";
    told(&mut h, 5, Ok((vec![version(Some(1_800_000_000_000), link), version(None, "<p>my very first try</p>")], true)));
    h.get_by_label_contains("Until 2027-01-15");
    h.get_by_label("Earlier");
    h.get_by_label("my very first try");
    h.get_by_label_contains("not shown");
    h.get_by_role_and_label(egui::accesskit::Role::Link, "the plan").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::OpenLink { address: "https://example.org/plan".into() }]);
    h.key_press(egui::Key::Escape);
    h.run();
    h.run();
    assert!(h.query_by_label("Done").is_none());
    assert!(h.get_by_label("Earlier versions").accesskit_node().is_focused());
}

#[test]
fn it_says_why_they_cannot_be_read() {
    let mut h = chat(false);
    select(&mut h, "my first try");
    h.get_by_label("Earlier versions").click();
    h.run();
    told(&mut h, 5, Err("This message has been deleted.".to_owned()));
    h.get_by_label("This message has been deleted.");
    h.get_by_label("Done").click();
    h.run();
    assert!(h.query_by_label("Done").is_none());
}
