//! T342c: a row in Activity says that the person was quoted, and leads to the room; it has no thread to view.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Update, Window, fonts};
use crewcraft_proto::activity::{ActivityFilter, ActivityItem, ActivityKind, ActivitySnapshot};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

#[test]
fn activity_says_who_quoted_you() {
    let mut h = Harness::builder()
        .with_size([1100.0, 800.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["general".into()] });
    h.state_mut()
        .apply(Update::Activity { filter: ActivityFilter::Badge, snapshot: ActivitySnapshot { head: 2, seen: 0, unread: 2, ..Default::default() } });
    h.run();
    h.get_by_label("Activity (2)").click();
    h.run();
    let row = |id, mentioned| ActivityItem {
        id,
        room: "general".into(),
        actor: "bo@example.org".into(),
        at_ms: 1,
        target: id + 10,
        parent: None,
        kind: ActivityKind::Quote { mentioned },
        snippet: format!("answer {id}"),
    };
    let snapshot = ActivitySnapshot { head: 2, seen: 0, unread: 2, more: false, items: vec![row(2, true), row(1, false)] };
    h.state_mut().apply(Update::Activity { filter: ActivityFilter::All, snapshot });
    h.run();
    h.get_by_label("Quoted your message");
    h.get_by_label("Mention and quote");
    h.get_by_label("answer 1");
    assert!(h.query_by_label("View thread").is_none());
}
