//! T441: important and urgent messages in the window, driven headless through egui's accessibility tree and, where it says
//! so, from the keyboard. A mark is chosen for one message and said in words; an urgent message that is not read is told
//! again every two minutes, and not for ever.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::{Importance, RoomSettings, Shown};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, FileChip, Notification, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::{Event, Key};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "general";
const SITE: &str = "site";
const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const IMPORTANT: &str = "This message is important";
const URGENT: &str = "This message is urgent";

fn line(cursor: u64, author: &str, html: &str) -> Line {
    Line { cursor, author: author.into(), html: html.into(), edited: false }
}

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn press(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press(key);
    settle(h);
}

fn click(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    settle(h);
}

/// Type into whatever has keyboard focus, as a keyboard does.
fn typed(h: &mut Harness<'_, Window>, text: &str) {
    h.event(Event::Text(text.into()));
    settle(h);
}

/// Tab to the control named `label` and press Enter on it.
#[track_caller]
fn activate(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..60 {
        press(h, Key::Tab);
        if h.query_by_label(label).is_some_and(|node| node.is_focused()) {
            return press(h, Key::Enter);
        }
    }
    panic!("Tab did not reach {label:?}");
}

/// What the window asked for, apart from reading and syncing rooms.
fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let commands = h.state_mut().take_actions().into_iter().filter_map(|action| match action {
        Action::Room(Command::Read { .. } | Command::Sync { .. }) => None,
        Action::Room(command) => Some(command),
        _ => None,
    });
    commands.collect()
}

/// Ana in `general`, where Bo wrote something, with `site` beside it.
fn chat(size: [f32; 2], offered: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::MarksOffered(offered));
    apply(&mut h, Update::SignedIn { email: ME.into(), rooms: [ROOM, SITE].map(str::to_owned).into() });
    apply(
        &mut h,
        Update::Snapshot { room: ROOM.into(), shown: vec![Shown::Line(line(5, BO, "<p>the plan</p>")), Shown::Line(line(6, ME, "<p>yes</p>"))] },
    );
    if size == PHONE {
        h.state_mut().open_notified(ROOM);
        settle(&mut h);
    }
    h.state_mut().take_actions();
    h
}

/// Open `room` as choosing its notification does.
fn open(h: &mut Harness<'_, Window>, room: &str) {
    assert!(h.state_mut().open_notified(room));
    settle(h);
}

fn post(text: &str) -> Command {
    Command::Post { room: ROOM.into(), text: text.into() }
}

fn marked(importance: Importance, post: Command) -> Command {
    Command::Marked { importance, post: Box::new(post) }
}

fn composer_focused(h: &Harness<'_, Window>) -> bool {
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Message").is_focused()
}

#[test]
fn a_mark_is_chosen_from_the_keyboard_for_one_message() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, true);
        activate(&mut h, "Importance");
        assert!(h.get_by_label("Important").is_focused(), "{size:?}");
        assert_eq!(asked(&mut h), []);
        // Changing her mind gives focus back to where she was.
        press(&mut h, Key::Escape);
        assert!(h.get_by_label("Importance").is_focused(), "{size:?}");
        press(&mut h, Key::Enter);
        activate(&mut h, "Urgent");
        assert!(composer_focused(&h), "{size:?}");
        assert_eq!(h.get_by_label(URGENT).accesskit_node().live(), egui::accesskit::Live::Polite);
        typed(&mut h, "come quickly");
        press(&mut h, Key::Enter);
        assert_eq!(asked(&mut h), [marked(Importance::Urgent, post("come quickly"))], "{size:?}");
        // The next one is an ordinary message.
        typed(&mut h, "thanks");
        press(&mut h, Key::Enter);
        assert_eq!(asked(&mut h), [post("thanks")], "{size:?}");
        assert!(h.query_by_label(URGENT).is_none(), "{size:?}");
    }
}

#[test]
fn a_mark_can_be_taken_back_and_belongs_to_its_room() {
    let mut h = chat(DESKTOP, true);
    click(&mut h, "Importance");
    click(&mut h, "Important");
    assert_eq!(h.state().importance(ROOM), Some(Importance::Important));
    open(&mut h, SITE);
    assert_eq!(h.state().importance(SITE), None);
    h.get_by_label("Importance");
    open(&mut h, ROOM);
    click(&mut h, "Make it normal");
    assert!(composer_focused(&h));
    typed(&mut h, "never mind");
    press(&mut h, Key::Enter);
    assert_eq!(asked(&mut h), [post("never mind")]);
    // A server that takes no marks has no button for them.
    let h = chat(DESKTOP, false);
    assert!(h.query_by_label("Importance").is_none());
}

#[test]
fn files_go_with_the_mark_and_a_message_that_was_not_sent_has_it_back() {
    let mut h = chat(DESKTOP, true);
    apply(&mut h, Update::Uploaded { room: ROOM.into(), file: FileChip { file: [7; 16], name: "plan.png".into(), size: 5 } });
    click(&mut h, "Importance");
    click(&mut h, "Important");
    click(&mut h, "Send");
    let files = Command::PostFiles { room: ROOM.into(), text: String::new(), files: vec![[7; 16]] };
    assert_eq!(asked(&mut h), [marked(Importance::Important, files)]);

    apply(&mut h, Update::GivenBack { room: ROOM.into(), parent: None, text: "read this".into(), may_have_arrived: false });
    apply(&mut h, Update::MarkBack { room: ROOM.into(), importance: Importance::Important });
    h.get_by_label(IMPORTANT);
    click(&mut h, "Send");
    assert_eq!(asked(&mut h), [marked(Importance::Important, post("read this"))]);
}

#[test]
fn a_marked_message_says_so_above_its_words() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, true);
        apply(&mut h, Update::Marks { room: ROOM.into(), marks: vec![(5, Importance::Urgent), (6, Importance::Important)] });
        for (mark, words) in [("Urgent", "the plan"), ("Important", "yes")] {
            let (mark, words) = (h.get_by_label(mark).rect(), h.get_by_label(words).rect());
            assert!(mark.bottom() <= words.top() + 1.0, "{size:?}: {mark:?} {words:?}");
        }
        apply(&mut h, Update::Marks { room: ROOM.into(), marks: vec![] });
        assert!(h.query_by_label("Urgent").is_none());
    }
}

fn urgent(room: &str, cursor: u64) -> Update {
    Update::Urgent { room: room.into(), line: Some(line(cursor, BO, "<p>come quickly</p>")) }
}

/// An urgent message arrives in `room`, as the app's worker reports it.
fn arrives(h: &mut Harness<'_, Window>, room: &str, cursor: u64) {
    apply(h, Update::Marks { room: room.into(), marks: vec![(cursor, Importance::Urgent)] });
    apply(h, urgent(room, cursor));
    apply(h, Update::Newest { room: room.into(), line: line(cursor, BO, "<p>come quickly</p>") });
    apply(h, Update::Unread { room: room.into(), unread: 1 });
}

/// How often a notification for `room` was asked for since the last call.
fn told(h: &mut Harness<'_, Window>, room: &str) -> usize {
    let asked = h.state_mut().take_notifications();
    let shows = asked.iter().filter(|ask| matches!(ask, Notification::Show { room: of, body, .. } if of == room && body.starts_with("Urgent. ")));
    shows.count()
}

/// Time goes on: `seconds` from the start.
fn at(h: &mut Harness<'_, Window>, seconds: f64) {
    h.input_mut().time = Some(1000.0 + seconds);
    settle(h);
}

#[test]
fn an_urgent_message_is_told_again_until_it_is_read_and_not_for_ever() {
    let mut h = chat(DESKTOP, true);
    at(&mut h, 0.0);
    arrives(&mut h, SITE, 9);
    assert_eq!(told(&mut h, SITE), 1, "once, though the app says it twice");
    assert!(h.query_all_by_label("Urgent message in site: 1 unread").count() >= 1, "said in the status line");
    at(&mut h, 60.0);
    assert_eq!(told(&mut h, SITE), 0);
    at(&mut h, 130.0);
    assert_eq!(told(&mut h, SITE), 1);
    // Told again by the app (it reconnected), it is the same message.
    apply(&mut h, urgent(SITE, 9));
    assert_eq!(told(&mut h, SITE), 0);
    // She reads it on another device.
    apply(&mut h, Update::Urgent { room: SITE.into(), line: None });
    at(&mut h, 600.0);
    assert_eq!(told(&mut h, SITE), 0);

    // One that nobody reads stops by itself.
    arrives(&mut h, SITE, 12);
    let mut times = 0;
    for minute in 11..120 {
        at(&mut h, f64::from(minute) * 60.0);
        times += told(&mut h, SITE);
    }
    assert_eq!(times, 1 + 10);
    apply(&mut h, urgent(SITE, 12));
    assert_eq!(told(&mut h, SITE), 0, "and is not told anew");
}

#[test]
fn looking_at_the_room_muting_it_or_answering_ends_it() {
    let quiet = |h: &mut Harness<'_, Window>, what: &str| {
        told(h, SITE);
        at(h, 5000.0);
        assert_eq!(told(h, SITE), 0, "{what}");
    };
    let start = |away: bool| {
        let mut h = chat(DESKTOP, true);
        at(&mut h, 0.0);
        if away {
            // The room is open, and nobody is at the window.
            open(&mut h, SITE);
            h.input_mut().focused = false;
            settle(&mut h);
        }
        arrives(&mut h, SITE, 9);
        assert_eq!(told(&mut h, SITE), 1);
        h
    };
    let mut h = start(false);
    open(&mut h, SITE);
    quiet(&mut h, "she opened the room");
    let mut h = start(true);
    at(&mut h, 130.0);
    assert_eq!(told(&mut h, SITE), 1, "an open room nobody looks at");
    h.input_mut().focused = true;
    settle(&mut h);
    quiet(&mut h, "she is back at the window");
    let mut h = start(false);
    apply(&mut h, Update::RoomSettings { room: SITE.into(), settings: RoomSettings { muted: true, ..RoomSettings::default() } });
    quiet(&mut h, "she muted the room");
    arrives(&mut h, SITE, 10);
    assert_eq!(told(&mut h, SITE), 0, "a muted room stays quiet");
    let mut h = start(false);
    apply(&mut h, Update::Newest { room: SITE.into(), line: line(10, ME, "<p>coming</p>") });
    quiet(&mut h, "she answered from another device");
    let mut h = start(false);
    apply(&mut h, Update::SignedOut);
    quiet(&mut h, "she signed out");
}
