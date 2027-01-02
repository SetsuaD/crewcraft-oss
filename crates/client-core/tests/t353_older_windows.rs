//! T353: a room's view keeps track of the messages it has not loaded, and adds windows of them without moving its
//! cursor or losing what it holds (docs/GAP-REPLAY.md "Older windows"). A window that does not fit is refused whole.
#![allow(clippy::unwrap_used)]

use crewcraft_client_core::room_view::{CurrentWindow, RoomView, Unloaded};
use crewcraft_client_core::timeline::{Apply, Change};
use crewcraft_proto::current::{CurrentPage, CurrentRecord};

const ROOM: &str = "plans";

fn message(cursor: u64) -> CurrentRecord {
    CurrentRecord::Message { cursor, author: "ana@example.org".into(), html: format!("plan {cursor}"), edited: false, parent: None, sent_ms: None }
}

fn reaction(cursor: u64) -> CurrentRecord {
    CurrentRecord::Reaction { cursor, reaction: 1.into(), author: "bo@example.org".into() }
}

fn page(head: u64, older: bool, records: Vec<CurrentRecord>) -> CurrentPage {
    CurrentPage { room: ROOM.into(), head, index: 0, last: true, older, archived: false, records }
}

fn window(head: u64, older: bool, records: Vec<CurrentRecord>) -> CurrentWindow {
    let mut window = CurrentWindow::new(ROOM, head);
    assert!(window.page(page(head, older, records), 100).unwrap());
    window
}

/// A recovered room at head 100 that holds messages 90 and 95.
fn view() -> RoomView {
    let mut view = RoomView::new();
    view.install_current(window(100, true, vec![message(90), message(95)])).unwrap();
    assert_eq!(view.unloaded(), [Unloaded { after: 0, before: 90 }]);
    view
}

fn held(view: &RoomView) -> Vec<u64> {
    (1..=200).filter(|cursor| view.holds(*cursor)).collect()
}

#[test]
fn an_old_message_opens_a_hole_that_closes_from_either_end() {
    let mut view = view();
    // A window around message 40 leaves messages unloaded on both of its sides.
    assert_eq!(view.install_window(window(100, true, vec![message(38), message(40), message(42)]), Unloaded { after: 0, before: 90 }, true), Ok(3));
    assert_eq!(view.unloaded(), [Unloaded { after: 0, before: 38 }, Unloaded { after: 42, before: 90 }]);
    assert_eq!(held(&view), [38, 40, 42, 90, 95]);
    // The next ones after it, then the rest of the hole from its other end.
    assert_eq!(view.install_window(window(100, false, vec![message(44), message(46)]), Unloaded { after: 42, before: 90 }, true), Ok(2));
    assert_eq!(view.unloaded(), [Unloaded { after: 0, before: 38 }, Unloaded { after: 46, before: 90 }]);
    assert_eq!(view.install_window(window(100, false, vec![message(80)]), Unloaded { after: 46, before: 90 }, false), Ok(1));
    // Everything that was left had been deleted meanwhile: the range closes with nothing added.
    assert_eq!(view.install_window(window(100, false, Vec::new()), Unloaded { after: 0, before: 38 }, false), Ok(0));
    assert_eq!(view.unloaded(), []);
    assert_eq!(held(&view), [38, 40, 42, 44, 46, 80, 90, 95]);
    assert_eq!(view.cursor(), 100, "older messages do not move the cursor");
}

#[test]
fn a_window_that_does_not_fit_changes_nothing() {
    let all = Unloaded { after: 0, before: 90 };
    let mut incomplete = CurrentWindow::new(ROOM, 100);
    let mut first = page(100, false, vec![message(10)]);
    first.last = false;
    assert!(!incomplete.page(first, 100).unwrap());
    let cases = [
        ("a message at the range's end", window(100, false, vec![message(10), message(90)]), all, false),
        ("a range that is loaded", window(100, false, vec![message(10)]), Unloaded { after: 0, before: 95 }, false),
        ("an older head than the view's", window(99, false, vec![message(10)]), all, false),
        ("nothing, but more to come", window(100, false, Vec::new()), all, true),
        ("an unfinished window", incomplete, all, false),
    ];
    for (what, window, range, newer) in cases {
        let mut view = view();
        assert!(view.install_window(window, range, newer).is_err(), "{what} was installed");
        assert_eq!(view.unloaded(), [all], "{what}");
        assert_eq!(held(&view), [90, 95], "{what}");
    }
}

#[test]
fn a_window_ahead_of_the_view_agrees_with_it_once_the_events_between_arrive() {
    let mut view = view();
    // Between the view's head and the window's, message 40 was edited twice and message 50 deleted, and a reaction to
    // message 40 came, went and came back.
    let mut current = message(40);
    if let CurrentRecord::Message { html, edited, .. } = &mut current {
        *html = "second edit".into();
        *edited = true;
    }
    assert_eq!(view.install_window(window(103, false, vec![current, reaction(40)]), Unloaded { after: 0, before: 90 }, false), Ok(1));
    assert_eq!(view.event(101, Change::Edited { target: 40, html: "first edit".into() }), Apply::Applied);
    assert_eq!(view.event(102, Change::Edited { target: 40, html: "second edit".into() }), Apply::Applied);
    assert_eq!(view.event(103, Change::Deleted { target: 50 }), Apply::Applied);
    for on in [true, false, true] {
        view.react(40, "bo@example.org", 1, on);
    }
    assert_eq!(held(&view), [40, 90, 95]);
    assert!(view.shown().iter().any(|entry| format!("{entry:?}").contains("second edit")));
    assert_eq!(view.reactions()[&40][&1.into()].len(), 1);
}
