//! T478: a room view says which of the conversation's messages were deleted, whether it held them or read the room
//! after they were gone, and not of what may only be a message that is not loaded.

use crewcraft_client_core::room_view::RoomView;
use crewcraft_client_core::timeline::{Change, Line};

fn posted(text: &str) -> Change {
    Change::Posted { author: "bo@example.org".to_owned(), html: format!("<p>{text}</p>") }
}

fn deleted(view: &RoomView) -> Vec<u64> {
    view.deleted().collect()
}

#[test]
fn a_deleted_message_is_named_whether_or_not_it_was_seen() {
    let mut view = RoomView::new();
    view.event(1, posted("seen"));
    // The server sends a message that is already gone as an event without words.
    view.event(2, Change::Other);
    view.event(3, posted("stays"));
    assert_eq!(deleted(&view), []);
    view.event(4, Change::Deleted { target: 2 });
    view.event(5, Change::Deleted { target: 1 });
    assert_eq!(deleted(&view), [1, 2]);
}

#[test]
fn a_deleted_reply_is_out_of_its_thread_and_not_in_the_conversation() {
    let mut view = RoomView::new();
    view.event(1, posted("a question"));
    view.event(2, posted("an answer"));
    view.thread(2, 1);
    view.event(3, Change::Other);
    view.thread(3, 1);
    view.event(4, Change::Deleted { target: 2 });
    view.event(5, Change::Deleted { target: 3 });
    assert_eq!(deleted(&view), []);
    assert!(view.parents().is_empty(), "the thread counts no reply that is gone");
}

#[test]
fn after_a_snapshot_only_what_was_there_is_named() {
    let mut view = RoomView::new();
    view.event(1, posted("before"));
    view.event(2, Change::Deleted { target: 1 });
    view.snapshot(vec![Line { cursor: 40, author: "bo@example.org".to_owned(), html: "<p>held</p>".to_owned(), edited: false }], 50);
    assert_eq!(deleted(&view), []);
    // The message at 12 may be one that is not loaded.
    view.event(51, Change::Deleted { target: 12 });
    view.event(52, Change::Deleted { target: 40 });
    view.event(53, posted("new"));
    view.event(54, Change::Deleted { target: 53 });
    assert_eq!(deleted(&view), [40, 53]);
}
