//! What the person asks for is what they see, whichever area of the app is open: the messages a search found, and the
//! room of a notification they chose.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, SearchResult, Update, Window, fonts};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const BO: &str = "bo@example.org";
const AREAS: [&str; 6] = ["Chat", "Activity", "Calendar", "Files", "Saved", "Direct message"];

fn window(area: &str) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([1100.0, 640.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let line = |text: &str| vec![Shown::Line(Line { cursor: 1, author: BO.into(), html: format!("<p>{text}</p>"), edited: false })];
    for update in [
        Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["design".into(), "site".into()] },
        Update::Directs { offered: true, labels: Default::default() },
        Update::Snapshot { room: "design".into(), shown: line("The logo is ready") },
        Update::Snapshot { room: "site".into(), shown: line("The gate code changed") },
    ] {
        h.state_mut().apply(update);
    }
    h.run_steps(4);
    h.get_by_label(area).click();
    h.run_steps(4);
    h.state_mut().take_actions();
    h
}

#[test]
fn what_a_search_found_shows_whatever_was_open() {
    for area in AREAS {
        let mut h = window(area);
        h.get_by_label("Search messages").focus();
        h.run_steps(2);
        h.get_by_label("Search messages").type_text("gate");
        h.run_steps(2);
        h.get_by_label("Search").click();
        h.run_steps(2);
        assert!(h.state_mut().take_actions().iter().any(|action| matches!(action, Action::Room(_))), "{area}");
        let found = SearchResult { room: "site".into(), cursor: 1, author: BO.into(), snippet: "The gate code changed".into() };
        h.state_mut().apply(Update::SearchResults { query: "gate".into(), results: vec![found] });
        h.run_steps(4);
        h.get_by_label("bo@example.org in site: The gate code changed").click();
        h.run_steps(4);
        h.get_by_label("The gate code changed");
    }
}

#[test]
fn the_room_of_a_notification_shows_whatever_was_open() {
    for area in AREAS {
        let mut h = window(area);
        assert!(h.state_mut().open_notified("site"));
        h.run_steps(4);
        assert!(h.query_by_label("The gate code changed").is_some(), "{area}");
    }
}
