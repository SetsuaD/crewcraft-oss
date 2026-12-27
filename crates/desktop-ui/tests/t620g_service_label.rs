//! T620g: a service account's messages are marked as a service's wherever the window says who wrote something: above
//! its messages in a conversation, in saved messages, in search results and in Activity. Driven headless through
//! egui's accessibility tree, so what is asserted is what a screen reader is given. Only an address that is exactly a
//! service's is marked: an imported author whose address merely starts like one is shown as it is.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{SearchResult, Update, Window, fonts};
use crewcraft_proto::activity::{ActivityFilter, ActivityItem, ActivityKind, ActivitySnapshot};
use crewcraft_proto::request::SavedMessage;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ROOM: &str = "general";
const SERVICE: &str = "service:billing";
const PERSON: &str = "bo@example.org";
/// Addresses that start like a service's and are none: an imported author, another letter case, and names no service
/// can have.
const NOT_SERVICES: [&str; 4] = ["service:x@example.org", "Service:billing", "service:", "service:9lives"];

fn chat() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([1100.0, 800.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into()] });
    h.run();
    h.state_mut().take_actions();
    h
}

/// How many things the window shows with exactly this text.
fn shown(h: &Harness<'_, Window>, label: &str) -> usize {
    h.query_all_by_label(label).count()
}

#[test]
fn a_conversation_marks_a_services_messages_and_nobody_elses() {
    let mut h = chat();
    let authors = [SERVICE, PERSON].into_iter().chain(NOT_SERVICES);
    let lines = (1..)
        .zip(authors)
        .map(|(cursor, author)| Shown::Line(Line { cursor, author: author.to_owned(), html: format!("<p>message {cursor}</p>"), edited: false }));
    h.state_mut().apply(Update::Snapshot { room: ROOM.into(), shown: lines.collect() });
    h.run();

    // The service is its name and what it is, and its address is nowhere.
    assert_eq!(shown(&h, "billing"), 1);
    assert_eq!(shown(&h, "Service"), 1, "one author is a service");
    assert_eq!(shown(&h, SERVICE), 0);
    // Everyone else is their address, as before.
    for author in [PERSON].into_iter().chain(NOT_SERVICES) {
        assert_eq!(shown(&h, author), 1, "{author}");
    }
}

#[test]
fn saved_messages_mark_a_services_message() {
    let mut h = chat();
    h.get_by_label("Saved").click();
    h.run();
    let saved = |cursor: u64, author: &str| SavedMessage {
        room: ROOM.into(),
        cursor,
        author: author.into(),
        html: format!("<p>saved {cursor}</p>"),
        edited: false,
    };
    h.state_mut().apply(Update::SavedMessages { messages: vec![saved(1, SERVICE), saved(2, PERSON), saved(3, NOT_SERVICES[0])] });
    h.run();
    assert_eq!((shown(&h, "billing"), shown(&h, "Service"), shown(&h, SERVICE)), (1, 1, 0));
    assert_eq!((shown(&h, PERSON), shown(&h, NOT_SERVICES[0])), (1, 1));
}

#[test]
fn search_results_and_activity_say_that_an_author_is_a_service() {
    let mut h = chat();
    let result = |cursor: u64, author: &str| SearchResult { room: ROOM.into(), cursor, author: author.into(), snippet: "invoice 7".into() };
    h.state_mut()
        .apply(Update::SearchResults { query: "invoice".into(), results: vec![result(1, SERVICE), result(2, PERSON), result(3, NOT_SERVICES[0])] });
    h.run();
    // One line of text per result: the service's says so in words, the others are as they were.
    h.get_by_label("billing (service) in general: invoice 7");
    h.get_by_label("bo@example.org in general: invoice 7");
    h.get_by_label("service:x@example.org in general: invoice 7");
    h.get_by_label("Close search").click();
    h.run();

    let item = |id: u64, actor: &str| ActivityItem {
        id,
        room: ROOM.into(),
        actor: actor.into(),
        at_ms: 1,
        target: id + 10,
        parent: None,
        kind: ActivityKind::Message { mentioned: true, replied: false },
        snippet: "a mention".into(),
    };
    let snapshot = |items: Vec<ActivityItem>| ActivitySnapshot { head: 3, seen: 0, unread: 3, more: false, items };
    h.state_mut().apply(Update::Activity { filter: ActivityFilter::Badge, snapshot: snapshot(Vec::new()) });
    h.run();
    h.get_by_label("Activity (3)").click();
    h.run();
    h.state_mut().apply(Update::Activity {
        filter: ActivityFilter::All,
        snapshot: snapshot(vec![item(3, SERVICE), item(2, PERSON), item(1, NOT_SERVICES[1])]),
    });
    h.run();
    h.get_by_label("billing (service) in general");
    h.get_by_label("bo@example.org in general");
    h.get_by_label("Service:billing in general");
}
