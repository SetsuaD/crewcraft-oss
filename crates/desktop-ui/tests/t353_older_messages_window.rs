//! T353: loading older messages in the window, from the keyboard (rules 1, 2 and 4 of the Craft accessibility standard).
//! The control sits where the messages are missing; after it loads some, the message the person was reading stays in
//! view and has focus, and the status line says how many came. A search result that is not loaded is asked for, and a
//! reply among them opens its thread once it arrives.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::{GapNotice, Shown, Unloaded};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, FileChip, SearchResult, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::Key;
use egui::accesskit::Live;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ROOM: &str = "plans";
const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];

fn lines(cursors: impl Iterator<Item = u64>) -> Vec<Shown> {
    cursors.map(|cursor| Shown::Line(Line { cursor, author: "bo@example.org".into(), html: format!("plan {cursor}"), edited: false })).collect()
}

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

/// A room whose messages 101 to 150 are loaded and whose older ones are not.
fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into()] });
    let notice = GapNotice { after: 0, oldest: 120, head: 150, older: true, recovered: true };
    apply(&mut h, Update::Gap { room: ROOM.into(), notice });
    apply(&mut h, Update::Unloaded { room: ROOM.into(), ranges: vec![Unloaded { after: 0, before: 101 }] });
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines(101..=150) });
    if size == PHONE {
        h.get_by_label(ROOM).click();
        settle(&mut h);
    }
    h.state_mut().take_actions();
    h
}

/// Tab to the control named `label` and press Enter on it.
#[track_caller]
fn activate(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..200 {
        h.key_press(Key::Tab);
        settle(h);
        if h.query_by_label(label).is_some_and(|node| node.is_focused()) {
            h.key_press(Key::Enter);
            settle(h);
            return;
        }
    }
    panic!("Tab did not reach {label:?}");
}

fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    h.state_mut()
        .take_actions()
        .into_iter()
        .filter_map(|action| match action {
            Action::Room(command @ (Command::LoadOlder { .. } | Command::LoadAround { .. })) => Some(command),
            _ => None,
        })
        .collect()
}

#[track_caller]
fn assert_in_view(h: &Harness<'_, Window>, label: &str) {
    let (shown, screen) = (h.get_by_label(label).rect(), h.ctx.content_rect());
    assert!(screen.contains_rect(shown), "{label:?} is at {shown:?}, outside {screen:?}");
}

#[test]
fn loading_older_messages_keeps_the_readers_place_and_says_what_came() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size);
        assert!(h.query_by_label("Earlier current messages are not loaded in this window.").is_none(), "the control says it instead");
        activate(&mut h, "Load older messages");
        let place = h.get_by_label("plan 101").rect().top();
        let range = Unloaded { after: 0, before: 101 };
        assert_eq!(asked(&mut h), [Command::LoadOlder { room: ROOM.into(), range, oldest: false }]);
        // While they load, the control cannot be pressed again.
        assert!(h.get_by_label("Load older messages").accesskit_node().is_disabled());
        assert_eq!(h.get_by_label("Loading messages...").accesskit_node().live(), Live::Polite);

        h.state_mut().apply(Update::Unloaded { room: ROOM.into(), ranges: vec![Unloaded { after: 0, before: 51 }] });
        h.state_mut().apply(Update::Snapshot { room: ROOM.into(), shown: lines(51..=150) });
        apply(&mut h, Update::LoadedOlder { room: ROOM.into(), added: Some(50) });
        assert!(h.get_by_label("plan 101").is_focused(), "reading goes on from the same message");
        assert_in_view(&h, "plan 101");
        assert!((h.get_by_label("plan 101").rect().top() - place).abs() < 2.0, "it stays where it was");
        assert_eq!(h.get_by_label("50 messages loaded.").accesskit_node().live(), Live::Polite);

        // One that does not work leaves the control ready, with focus on it.
        activate(&mut h, "Load older messages");
        apply(&mut h, Update::Failed("The server could not be reached.".into()));
        apply(&mut h, Update::LoadedOlder { room: ROOM.into(), added: None });
        let control = h.get_by_label("Load older messages");
        assert!(control.is_focused() && !control.accesskit_node().is_disabled());
    }
}

#[test]
fn a_hole_between_loaded_messages_loads_from_either_end() {
    let mut h = chat(DESKTOP);
    let hole = Unloaded { after: 40, before: 101 };
    apply(&mut h, Update::Unloaded { room: ROOM.into(), ranges: vec![hole] });
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines((1..=40).chain(101..=150)) });
    h.get_by_label("Some messages here are not loaded.");
    assert!(h.query_by_label("Load older messages").is_none());
    let place = |h: &Harness<'_, Window>, label: &str| h.get_by_label(label).rect().center().y;
    assert!(place(&h, "plan 40") < place(&h, "Load the next messages"));
    assert!(place(&h, "Load the previous messages") < place(&h, "plan 101"));

    activate(&mut h, "Load the next messages");
    assert_eq!(asked(&mut h), [Command::LoadOlder { room: ROOM.into(), range: hole, oldest: true }]);
    h.state_mut().apply(Update::Unloaded { room: ROOM.into(), ranges: Vec::new() });
    h.state_mut().apply(Update::Snapshot { room: ROOM.into(), shown: lines(1..=150) });
    apply(&mut h, Update::LoadedOlder { room: ROOM.into(), added: Some(60) });
    assert!(h.get_by_label("plan 41").is_focused(), "reading goes on with the first new message");
    assert!(h.query_by_label("Some messages here are not loaded.").is_none());
}

/// The room with a search result for `cursor` opened.
fn open(cursor: u64) -> Harness<'static, Window> {
    let mut h = chat(DESKTOP);
    open_result(&mut h, cursor);
    h
}

fn open_result(h: &mut Harness<'_, Window>, cursor: u64) {
    let result = SearchResult { room: ROOM.into(), cursor, author: "bo@example.org".into(), snippet: format!("plan {cursor}") };
    apply(h, Update::SearchResults { query: "plan".into(), results: vec![result] });
    h.get_by_label(&format!("bo@example.org in plans: plan {cursor}")).click();
    settle(h);
}

/// Fifty older messages arrive, as the worker sends them.
fn older_arrive(h: &mut Harness<'_, Window>) {
    h.state_mut().apply(Update::Unloaded { room: ROOM.into(), ranges: vec![Unloaded { after: 0, before: 51 }] });
    apply(h, Update::Snapshot { room: ROOM.into(), shown: lines(51..=150) });
    apply(h, Update::LoadedOlder { room: ROOM.into(), added: Some(50) });
}

#[test]
fn messages_that_arrive_after_the_person_moved_on_disturb_nothing() {
    // Writing a message.
    let mut h = chat(DESKTOP);
    activate(&mut h, "Load older messages");
    let composer = |h: &Harness<'_, Window>| h.get_by_role(egui::accesskit::Role::MultilineTextInput).is_focused();
    h.get_by_role(egui::accesskit::Role::MultilineTextInput).focus();
    settle(&mut h);
    assert!(composer(&h));
    older_arrive(&mut h);
    assert!(composer(&h), "focus stays in the message being written");
    // The same when the load does not work.
    activate(&mut h, "Load older messages");
    h.get_by_role(egui::accesskit::Role::MultilineTextInput).focus();
    settle(&mut h);
    apply(&mut h, Update::LoadedOlder { room: ROOM.into(), added: None });
    assert!(composer(&h));

    // Back at the newest messages.
    let mut h = chat(DESKTOP);
    activate(&mut h, "Load older messages");
    h.get_by_label("plan 130").scroll_to_me();
    settle(&mut h);
    let place = h.get_by_label("plan 130").rect().top();
    older_arrive(&mut h);
    assert!((h.get_by_label("plan 130").rect().top() - place).abs() < 2.0, "the messages being read stay where they were");

    // In another room, and back.
    let mut h = chat(DESKTOP);
    apply(&mut h, Update::SearchResults { query: "plan".into(), results: Vec::new() });
    h.key_press(Key::Escape);
    settle(&mut h);
    activate(&mut h, "Load older messages");
    h.get_by_label("Files").click();
    settle(&mut h);
    older_arrive(&mut h);
    h.key_press(Key::Escape);
    settle(&mut h);
    assert!(h.get_by_label("Files").is_focused(), "closing the pane puts focus where it says, not on a message");
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba([200, 30, 30, 255]));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// Press the control named `label` with the mouse, after bringing it into view.
fn click(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).scroll_to_me();
    settle(h);
    h.get_by_label(label).click();
    settle(h);
}

#[test]
fn what_is_being_read_stays_in_place_whatever_arrives() {
    let bottom = |h: &Harness<'_, Window>, label: &str| h.get_by_label(label).rect().bottom();
    let same = |h: &Harness<'_, Window>, label: &str, was: f32| {
        let now = bottom(h, label);
        assert!((now - was).abs() < 2.0, "{label} moved from {was} to {now}");
    };

    // The first message is a reply, and the message it answers is among those that arrive: it moves to its thread.
    let mut h = chat(DESKTOP);
    apply(&mut h, Update::Threads { room: ROOM.into(), parents: vec![(101, 60)] });
    click(&mut h, "Load older messages");
    let was = bottom(&h, "plan 102");
    older_arrive(&mut h);
    same(&h, "plan 102", was);

    // Then an image among the messages above appears.
    let photo = FileChip { file: [1; 16], name: "photo.png".into(), size: 900 };
    apply(&mut h, Update::Attachments { room: ROOM.into(), files: vec![(70, vec![photo.clone()])] });
    let was = bottom(&h, "plan 102");
    apply(&mut h, Update::Preview { file: [1; 16], bytes: png(200, 400) });
    assert!(h.state().previewed(&[1; 16]));
    same(&h, "plan 102", was);

    // An image appears in the message being read itself, below its text.
    let (first, cursor) = ("plan 51", 51);
    h.get_by_label(first).scroll_to_me();
    settle(&mut h);
    let another = FileChip { file: [2; 16], name: "photo.png".into(), size: 900 };
    apply(&mut h, Update::Attachments { room: ROOM.into(), files: vec![(70, vec![photo]), (cursor, vec![another])] });
    let was = bottom(&h, first);
    apply(&mut h, Update::Preview { file: [2; 16], bytes: png(200, 400) });
    same(&h, first, was);

    // The message being read is edited to a longer one: it grows below its start.
    let was = h.get_by_label(first).rect().top();
    let long = format!("{first} {}", "and more ".repeat(400));
    let edited = lines(51..=150).into_iter().map(|shown| match shown {
        Shown::Line(line) if line.cursor == cursor => Shown::Line(Line { html: long.clone(), edited: true, ..line }),
        other => other,
    });
    let edited = edited.collect();
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: edited });
    let now = h.get_by_label_contains(&format!("{first} and more")).rect().top();
    assert!((now - was).abs() < 2.0, "the edited message moved from {was} to {now}");

    // Between two loaded parts, each control keeps the message it continues.
    for (control, beside) in [("Load the previous messages", "plan 101"), ("Load the next messages", "plan 40")] {
        let mut h = chat(DESKTOP);
        apply(&mut h, Update::Unloaded { room: ROOM.into(), ranges: vec![Unloaded { after: 40, before: 101 }] });
        apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines((1..=40).chain(101..=150)) });
        click(&mut h, control);
        let was = bottom(&h, beside);
        let notice = GapNotice { after: 0, oldest: 120, head: 150, older: false, recovered: true };
        h.state_mut().apply(Update::Gap { room: ROOM.into(), notice });
        h.state_mut().apply(Update::Unloaded { room: ROOM.into(), ranges: Vec::new() });
        h.state_mut().apply(Update::Snapshot { room: ROOM.into(), shown: lines(1..=150) });
        apply(&mut h, Update::LoadedOlder { room: ROOM.into(), added: Some(60) });
        same(&h, beside, was);
    }

    // At the newest messages, the conversation goes on following them.
    let mut h = chat(DESKTOP);
    click(&mut h, "Load older messages");
    h.get_by_label("plan 150").scroll_to_me();
    settle(&mut h);
    h.state_mut().apply(Update::Unloaded { room: ROOM.into(), ranges: vec![Unloaded { after: 0, before: 51 }] });
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines(51..=180) });
    apply(&mut h, Update::LoadedOlder { room: ROOM.into(), added: Some(50) });
    assert_in_view(&h, "plan 180");
}

#[test]
fn a_message_opened_while_others_load_is_the_one_shown() {
    let mut h = chat(DESKTOP);
    activate(&mut h, "Load older messages");
    let result = SearchResult { room: ROOM.into(), cursor: 120, author: "bo@example.org".into(), snippet: "plan 120".into() };
    apply(&mut h, Update::SearchResults { query: "plan".into(), results: vec![result] });
    older_arrive(&mut h);
    h.get_by_label("bo@example.org in plans: plan 120").click();
    settle(&mut h);
    assert_in_view(&h, "plan 120");
    assert!(!h.get_by_label("plan 101").is_focused());
}

#[test]
fn an_opened_message_stays_in_view_when_an_answer_to_an_earlier_request_or_an_image_comes() {
    let mut h = chat(DESKTOP);
    open_result(&mut h, 30);
    open_result(&mut h, 120);
    assert_in_view(&h, "plan 120");
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines((1..=40).chain(101..=150)) });
    apply(&mut h, Update::LoadedAround { room: ROOM.into(), target: 30, found: Some(true) });
    assert_in_view(&h, "plan 120");

    // Whichever frame the image comes in.
    for frames in 0..6 {
        let mut h = chat(DESKTOP);
        let photo = FileChip { file: [1; 16], name: "photo.png".into(), size: 900 };
        apply(&mut h, Update::Attachments { room: ROOM.into(), files: vec![(145, vec![photo])] });
        let result = SearchResult { room: ROOM.into(), cursor: 105, author: "bo@example.org".into(), snippet: "plan 105".into() };
        apply(&mut h, Update::SearchResults { query: "plan".into(), results: vec![result] });
        h.get_by_label("bo@example.org in plans: plan 105").click();
        for _ in 0..frames {
            h.step();
        }
        apply(&mut h, Update::Preview { file: [1; 16], bytes: png(200, 400) });
        assert_in_view(&h, "plan 105");
    }
}

#[test]
fn a_reconnect_leaves_the_reader_where_they_were() {
    let mut h = chat(DESKTOP);
    h.get_by_label("plan 110").scroll_to_me();
    settle(&mut h);
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into()] });
    assert_in_view(&h, "plan 110");
    let was = h.get_by_label("plan 110").rect().bottom();
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines(90..=150) });
    assert!((h.get_by_label("plan 110").rect().bottom() - was).abs() < 2.0);
}

#[test]
fn closing_the_thread_of_a_message_still_on_its_way_cancels_it() {
    let mut h = chat(DESKTOP);
    apply(&mut h, Update::Threads { room: ROOM.into(), parents: vec![(140, 3)] });
    open_result(&mut h, 140);
    h.get_by_label("Close thread").click();
    settle(&mut h);
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines((1..=40).chain(101..=150)) });
    apply(&mut h, Update::LoadedAround { room: ROOM.into(), target: 140, found: Some(true) });
    assert_eq!((h.state().open_thread(), h.state().focus()), (None, None));
    assert_in_view(&h, "plan 150");
}

#[test]
fn a_message_opened_before_a_room_is_back_after_a_reconnect_is_asked_for() {
    let mut h = chat(DESKTOP);
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines((1..=40).chain(101..=150)) });
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into()] });
    open_result(&mut h, 3);
    assert!(asked(&mut h).is_empty(), "the room is not back yet");
    h.state_mut().apply(Update::Unloaded { room: ROOM.into(), ranges: vec![Unloaded { after: 0, before: 101 }] });
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines(101..=150) });
    assert_eq!(asked(&mut h), vec![Command::LoadAround { room: ROOM.into(), target: 3 }]);
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines((1..=40).chain(101..=150)) });
    assert_in_view(&h, "plan 3");
}

#[test]
fn on_a_phone_messages_that_arrive_behind_a_thread_leave_the_message_it_was_opened_from_in_view() {
    let mut h = chat(PHONE);
    click(&mut h, "Load older messages");
    click(&mut h, "plan 110");
    click(&mut h, "Reply");
    assert_eq!(h.state().open_thread(), Some((ROOM, 110)));
    older_arrive(&mut h);
    h.get_by_label("Close thread").click();
    settle(&mut h);
    assert_in_view(&h, "plan 110");
    assert!(h.get_by_label("plan 110").is_focused());
}

#[test]
fn closing_a_thread_as_messages_arrive_gives_focus_back_to_its_opener() {
    let mut h = chat(DESKTOP);
    apply(&mut h, Update::Threads { room: ROOM.into(), parents: vec![(150, 103)] });
    activate(&mut h, "Load older messages");
    h.get_by_label("1 reply").focus();
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(h.state().open_thread(), Some((ROOM, 103)));
    // All in one frame.
    h.key_press(Key::Escape);
    h.state_mut().apply(Update::Unloaded { room: ROOM.into(), ranges: vec![Unloaded { after: 0, before: 51 }] });
    h.state_mut().apply(Update::Snapshot { room: ROOM.into(), shown: lines(51..=150) });
    apply(&mut h, Update::LoadedOlder { room: ROOM.into(), added: Some(50) });
    assert_eq!(h.state().open_thread(), None);
    assert!(h.get_by_label("1 reply").is_focused());
}

#[test]
fn opening_something_else_cancels_a_message_still_on_its_way() {
    let mut h = open(30);
    open_result(&mut h, 120);
    h.state_mut().apply(Update::Threads { room: ROOM.into(), parents: vec![(30, 3)] });
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines((1..=40).chain(101..=150)) });
    apply(&mut h, Update::LoadedAround { room: ROOM.into(), target: 30, found: Some(true) });
    assert_eq!((h.state().open_thread(), h.state().focus()), (None, Some((ROOM, 120))));

    // One that could not be loaded is given up, so the room follows new messages again.
    let mut h = open(30);
    apply(&mut h, Update::LoadedAround { room: ROOM.into(), target: 30, found: None });
    assert_eq!(h.state().focus(), None);
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines(101..=170) });
    assert_in_view(&h, "plan 170");
}

#[test]
fn a_loaded_reply_brings_the_message_it_answers_and_a_deleted_message_says_so() {
    let mut h = chat(DESKTOP);
    apply(&mut h, Update::Threads { room: ROOM.into(), parents: vec![(140, 3)] });
    open_result(&mut h, 140);
    assert_eq!(asked(&mut h), [Command::LoadAround { room: ROOM.into(), target: 140 }]);
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines((1..=40).chain(101..=150)) });
    assert_eq!((h.state().open_thread(), h.state().focus()), (Some((ROOM, 3)), Some((ROOM, 3))));

    // Deleted from among the loaded messages since it was found.
    let mut h = chat(DESKTOP);
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines((101..=150).filter(|cursor| *cursor != 120)) });
    open_result(&mut h, 120);
    assert_eq!(asked(&mut h), [Command::LoadAround { room: ROOM.into(), target: 120 }]);
    apply(&mut h, Update::LoadedAround { room: ROOM.into(), target: 120, found: Some(false) });
    h.get_by_label("That message is no longer in this room.");
}

#[test]
fn a_result_that_is_not_loaded_is_asked_for_and_opens_when_it_arrives() {
    // A loaded message needs nothing.
    assert_eq!(asked(&mut open(120)), []);

    let mut h = open(30);
    assert_eq!(asked(&mut h), [Command::LoadAround { room: ROOM.into(), target: 30 }]);
    // It is a reply, which is only known when it arrives: its thread opens, on the message it answers.
    h.state_mut().apply(Update::Unloaded { room: ROOM.into(), ranges: vec![Unloaded { after: 40, before: 101 }] });
    h.state_mut().apply(Update::Threads { room: ROOM.into(), parents: vec![(30, 3)] });
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines((1..=40).chain(101..=150)) });
    assert_eq!(h.state().open_thread(), Some((ROOM, 3)));
    assert_eq!(h.state().focus(), Some((ROOM, 3)));
    h.get_by_label("Some replies may not be loaded.");
    apply(&mut h, Update::LoadedAround { room: ROOM.into(), target: 30, found: Some(true) });
    // Closing the thread is not undone by the room's next snapshot.
    h.get_by_label("Close thread").click();
    settle(&mut h);
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: lines((1..=40).chain(101..=151)) });
    assert_eq!(h.state().open_thread(), None);

    // In a room that is not here yet, the message is asked for once the room comes without it.
    let mut h = chat(DESKTOP);
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into(), "other".into()] });
    let result = SearchResult { room: "other".into(), cursor: 30, author: "bo@example.org".into(), snippet: "plan 30".into() };
    apply(&mut h, Update::SearchResults { query: "plan".into(), results: vec![result] });
    h.get_by_label("bo@example.org in other: plan 30").click();
    settle(&mut h);
    assert_eq!(asked(&mut h), []);
    apply(&mut h, Update::Unloaded { room: "other".into(), ranges: vec![Unloaded { after: 0, before: 101 }] });
    for _ in 0..2 {
        apply(&mut h, Update::Snapshot { room: "other".into(), shown: lines(101..=150) });
    }
    assert_eq!(asked(&mut h), [Command::LoadAround { room: "other".into(), target: 30 }]);

    // One that is gone says so, and the room opens on its newest messages.
    let mut h = open(30);
    apply(&mut h, Update::LoadedAround { room: ROOM.into(), target: 30, found: Some(false) });
    h.get_by_label("That message is no longer in this room.");
    assert_eq!(h.state().focus(), None);
    assert_in_view(&h, "plan 150");
}
