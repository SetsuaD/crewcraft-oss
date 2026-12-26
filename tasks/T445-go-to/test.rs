//! Keyboard shortcuts, the box that goes to a room, a person or a command, and the list of the shortcuts (T445).
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::{OpenCall, RoomSetting, RoomSettings, Shown};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::quiet::QuietTimes;
use crewcraft_desktop_ui::{Action, Clock, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const CTRL: Modifiers = Modifiers::COMMAND;
const NARROW: [f32; 2] = [500.0, 700.0];
const BOX: &str = "Room, person or command";
const NOW: u64 = 1_795_695_600_000;

/// Rooms design, plans, site and zebra, and a direct message with bo; design is open.
fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().set_clock(Clock { now_ms: || NOW, offset_seconds: |_| 0 });
    h.state_mut().set_quiet_times(QuietTimes::default());
    let rooms = ["design", "dm-1", "plans", "site", "zebra"];
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: rooms.map(str::to_owned).to_vec() });
    let labels = [("dm-1".to_owned(), "bo@example.org".to_owned())];
    for update in
        [Update::Directs { offered: true, labels: labels.into_iter().collect() }, Update::CreateRoomsOffered(true), Update::MembersOffered(true)]
    {
        apply(&mut h, update);
    }
    for room in rooms {
        let line = Line { cursor: 1, author: "bo@example.org".into(), html: format!("<p>Hello {room}</p>"), edited: false };
        apply(&mut h, Update::Snapshot { room: room.into(), shown: vec![Shown::Line(line)] });
    }
    choose(&mut h, "design");
    assert_eq!(h.state().selected_room(), Some("design"));
    h
}

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn press(h: &mut Harness<'_, Window>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    settle(h);
}

/// Go to the first thing that fits `typed`.
fn choose(h: &mut Harness<'_, Window>, typed: &str) {
    open_box(h, typed);
    press(h, Modifiers::NONE, Key::Enter);
    h.state_mut().take_actions();
}

fn open_box(h: &mut Harness<'_, Window>, typed: &str) {
    press(h, CTRL, Key::K);
    h.get_by_label(BOX).type_text(typed);
    settle(h);
}

/// The names of the buttons in the box's list, in order.
fn offered(h: &Harness<'_, Window>) -> Vec<String> {
    let below = h.get_by_label_contains(" found.").rect().bottom();
    let within = h.get_by_label(BOX).rect().x_range();
    let mut buttons: Vec<_> = h
        .query_all_by_role(Role::Button)
        .filter(|node| node.rect().top() >= below && within.contains(node.rect().center().x) && node.rect().width() > within.span() - 30.0)
        .map(|node| (node.rect().top(), node.accesskit_node().label().unwrap_or_default()))
        .collect();
    buttons.sort_by(|a, b| a.0.total_cmp(&b.0));
    buttons.into_iter().map(|(_, name)| name).collect()
}

#[track_caller]
fn assert_focused(h: &Harness<'_, Window>, label: &str) {
    assert!(h.get_by_label(label).is_focused(), "{label} has no focus");
}

fn sent(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let actions = h.state_mut().take_actions();
    actions.into_iter().filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None }).collect()
}

#[test]
fn typing_part_of_a_name_and_enter_goes_there_ready_to_write() {
    for size in [[1100.0, 700.0], NARROW] {
        let mut h = chat(size);
        open_box(&mut h, "SIT");
        assert_eq!(offered(&h)[0], "site");
        press(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(h.state().selected_room(), Some("site"));
        assert!(h.query_by_label(BOX).is_none());
        h.get_by_label("Hello site");
        h.get_by_label("Opened site.");
        assert_focused(&h, "Message");
        // A direct message goes by the other person's address.
        choose(&mut h, "bo@");
        assert_eq!(h.state().selected_room(), Some("dm-1"));
    }
}

#[test]
fn the_box_opens_a_room_from_any_area_and_from_what_a_search_found() {
    let mut h = chat([1100.0, 700.0]);
    for area in [Key::Num1, Key::Num3, Key::Num4, Key::Num5] {
        press(&mut h, CTRL, area);
        choose(&mut h, "zebra");
        h.get_by_label("Hello zebra");
        choose(&mut h, "design");
    }
    apply(&mut h, Update::SearchResults { query: "gate".into(), results: Vec::new() });
    choose(&mut h, "zebra");
    h.get_by_label("Hello zebra");
}

#[test]
fn the_best_fit_comes_first_and_a_slash_leaves_only_commands() {
    let mut h = chat([1100.0, 700.0]);
    let rooms = ["design", "old plans", "plans", "airplanes", "dm-1"];
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: rooms.map(str::to_owned).to_vec() });
    open_box(&mut h, "plan");
    assert_eq!(offered(&h), ["plans", "old plans", "airplanes", "Find people: plan"]);
    press(&mut h, Modifiers::NONE, Key::Escape);
    open_box(&mut h, "/ room new");
    assert_eq!(offered(&h), ["Make a new room"]);
    press(&mut h, Modifiers::NONE, Key::Escape);
    open_box(&mut h, "/plan");
    h.get_by_label("Nothing matches.");
    // Enter then takes nothing, and one can go on typing.
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert_focused(&h, BOX);
}

#[test]
fn unread_rooms_come_first_and_many_rooms_are_cut_short_and_say_so() {
    let mut h = chat([1100.0, 700.0]);
    let rooms: Vec<_> = ["design".to_owned()].into_iter().chain((10..30).map(|n| format!("team {n}"))).collect();
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms });
    apply(&mut h, Update::Unread { room: "team 25".into(), unread: 3 });
    apply(&mut h, Update::Unread { room: "team 26".into(), unread: 9 });
    apply(&mut h, Update::RoomSettings { room: "team 26".into(), settings: RoomSettings { muted: true, ..RoomSettings::default() } });
    press(&mut h, CTRL, Key::K);
    let shown = offered(&h);
    assert_eq!(shown[..2], ["team 25  (3)", "team 10"]);
    assert!(!shown.iter().any(|name| name.starts_with("team 29")), "{shown:?}");
    h.get_by_label("Type a name to see more rooms.");
    h.get_by_label(BOX).type_text("29");
    settle(&mut h);
    assert_eq!(offered(&h)[0], "team 29");
    assert!(h.query_by_label("Type a name to see more rooms.").is_none());
}

#[test]
fn arrows_move_the_focus_and_esc_gives_it_back() {
    let mut h = chat([1100.0, 700.0]);
    assert_focused(&h, "Message");
    press(&mut h, CTRL, Key::K);
    assert_focused(&h, BOX);
    let list = offered(&h);
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    let second = |h: &Harness<'_, Window>| h.query_all_by_label(&list[1]).any(|node| node.is_focused());
    assert!(second(&h), "{list:?}");
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    assert_focused(&h, BOX);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_label(BOX).is_none());
    assert_focused(&h, "Message");
    // Esc closed the box, and nothing under it.
    press(&mut h, CTRL, Key::Num4);
    press(&mut h, CTRL, Key::K);
    press(&mut h, Modifiers::NONE, Key::Escape);
    h.get_by_label("Refresh files");
    // From its button in the app bar as well.
    h.get_by_label("Go to").click();
    settle(&mut h);
    assert_focused(&h, BOX);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_focused(&h, "Go to");
}

#[test]
fn a_person_who_is_in_no_direct_message_is_looked_for() {
    let mut h = chat([1100.0, 700.0]);
    open_box(&mut h, "carol");
    assert_eq!(offered(&h), ["Find people: carol"]);
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert_focused(&h, "Find people by email address");
    assert!(sent(&mut h).iter().any(|command| matches!(command, Command::FindPeople { query } if query == "carol")));
}

#[test]
fn every_area_has_its_key() {
    let mut h = chat([1100.0, 700.0]);
    for (modifiers, key, there) in [
        (CTRL, Key::Num1, "All activity"),
        (CTRL, Key::Num3, "Schedule a meeting"),
        (CTRL, Key::Num4, "Refresh files"),
        (CTRL, Key::Num5, "Refresh saved messages"),
        (CTRL, Key::Num2, "Hello design"),
        (CTRL, Key::N, "Find people by email address"),
        (CTRL | Modifiers::SHIFT, Key::N, "Room name"),
    ] {
        assert!(h.query_by_label(there).is_none() || key == Key::Num2, "{there} before {key:?}");
        press(&mut h, modifiers, key);
        assert!(h.query_by_label(there).is_some(), "{there} after {key:?}");
    }
    press(&mut h, CTRL, Key::F);
    assert_focused(&h, "Search messages");
}

#[test]
fn moving_between_rooms_follows_the_list() {
    for size in [[1100.0, 700.0], NARROW] {
        let mut h = chat(size);
        // By what the list shows: bo@example.org, design, plans, site, zebra.
        let go = |h: &mut Harness<'_, Window>, modifiers, key, there| {
            press(h, modifiers, key);
            assert_eq!(h.state().selected_room(), Some(there), "{size:?}: {key:?}");
        };
        go(&mut h, Modifiers::ALT, Key::ArrowDown, "plans");
        h.get_by_label("Hello plans");
        assert_focused(&h, "Message");
        go(&mut h, Modifiers::ALT, Key::ArrowUp, "design");
        go(&mut h, Modifiers::ALT, Key::ArrowUp, "dm-1");
        go(&mut h, Modifiers::ALT, Key::ArrowUp, "dm-1");
        // The next unread one is past the end and round again, and a muted one is passed over.
        go(&mut h, Modifiers::ALT, Key::ArrowDown, "design");
        apply(&mut h, Update::Unread { room: "dm-1".into(), unread: 1 });
        apply(&mut h, Update::Unread { room: "site".into(), unread: 1 });
        apply(&mut h, Update::RoomSettings { room: "site".into(), settings: RoomSettings { muted: true, ..RoomSettings::default() } });
        go(&mut h, Modifiers::ALT | Modifiers::SHIFT, Key::ArrowDown, "dm-1");
        go(&mut h, Modifiers::ALT | Modifiers::SHIFT, Key::ArrowDown, "dm-1");
        h.get_by_label("No room has unread messages.");
    }
}

#[test]
fn f6_goes_between_the_rooms_and_the_message_box() {
    let mut h = chat([1100.0, 700.0]);
    assert_focused(&h, "Message");
    press(&mut h, Modifiers::NONE, Key::F6);
    let room = |h: &Harness<'_, Window>| h.query_all_by_label("design").any(|node| node.is_focused());
    assert!(room(&h));
    press(&mut h, Modifiers::NONE, Key::F6);
    assert_focused(&h, "Message");
}

#[test]
fn commands_do_what_their_buttons_do() {
    let mut h = chat([1100.0, 700.0]);
    let room = || "design".to_owned();
    let set = |setting, on| Command::SetRoomSetting { room: room(), setting, on };
    apply(&mut h, Update::MentionsOnlyOffered(true));
    for (typed, command) in [
        ("mark read", Command::Read { room: room() }),
        ("mark unread", Command::MarkUnread { room: room(), target: 0 }),
        ("pin", set(RoomSetting::Pinned, true)),
        ("hide", set(RoomSetting::Hidden, true)),
        ("mute", set(RoomSetting::Muted, true)),
        ("only mentions", set(RoomSetting::MentionsOnly, true)),
        ("start call", Command::CallStart { room: room(), video: false }),
        ("start video", Command::CallStart { room: room(), video: true }),
        ("members", Command::ShowMembers { room: Some(room()) }),
    ] {
        open_box(&mut h, &format!("/{typed}"));
        press(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(sent(&mut h), [command], "{typed}");
    }
    // What is so already is offered the other way round.
    let settings = RoomSettings { pinned: true, muted: true, ..RoomSettings::default() };
    apply(&mut h, Update::RoomSettings { room: room(), settings });
    let call = |participants| OpenCall { call: 7, video: false, started_by: "bo@example.org".into(), started_ms: 0, participants };
    apply(&mut h, Update::Calls { room: room(), open: Some(call(vec!["bo@example.org".into()])), lines: Vec::new() });
    for (typed, command) in [
        ("unpin", set(RoomSetting::Pinned, false)),
        ("all messages", set(RoomSetting::MentionsOnly, false)),
        ("join", Command::CallJoin { room: room(), call: 7 }),
    ] {
        choose_and_check(&mut h, typed, &command);
    }
    open_box(&mut h, "/start call");
    h.get_by_label("Nothing matches.");
    press(&mut h, Modifiers::NONE, Key::Escape);
    apply(&mut h, Update::InCall { room: room(), call: Some(7), reason: None });
    choose_and_check(&mut h, "leave", &Command::CallLeave { room: room(), call: 7 });
    open_box(&mut h, "/start call");
    h.get_by_label("Nothing matches.");
}

fn choose_and_check(h: &mut Harness<'_, Window>, typed: &str, command: &Command) {
    open_box(h, &format!("/{typed}"));
    press(h, Modifiers::NONE, Key::Enter);
    assert_eq!(sent(h), std::slice::from_ref(command), "{typed}");
}

#[test]
fn notifications_can_be_paused_by_name() {
    let mut h = chat([1100.0, 700.0]);
    choose(&mut h, "/pause");
    h.get_by_label("Quiet until 13:20.");
    assert_eq!(h.state_mut().take_quiet_times().unwrap().paused_until, NOW + 3_600_000);
    choose(&mut h, "/pause");
    h.get_by_label("Notifications are on.");
    assert_eq!(h.state_mut().take_quiet_times().unwrap().paused_until, 0);
}

#[test]
fn the_list_of_shortcuts_opens_by_key_and_by_name_and_gives_the_focus_back() {
    let mut h = chat([1100.0, 700.0]);
    press(&mut h, Modifiers::NONE, Key::F1);
    h.get_by_label("Keyboard shortcuts");
    h.get_by_label("Go to the next unread room");
    h.get_by_label("Send the message");
    assert_focused(&h, "Done");
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(h.query_by_label("Keyboard shortcuts").is_none());
    assert_focused(&h, "Message");
    choose(&mut h, "/shortcuts");
    h.get_by_label("Keyboard shortcuts");
    // Under a dialog no key does anything.
    press(&mut h, CTRL, Key::Num4);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_label("Refresh files").is_none());
    assert_focused(&h, "Message");
}

#[test]
fn in_a_short_window_the_arrows_reach_the_last_shortcut() {
    let mut h = chat([620.0, 400.0]);
    press(&mut h, Modifiers::NONE, Key::F1);
    let in_view = |h: &Harness<'_, Window>| h.get_by_label("Tab, Shift+Tab").rect().bottom() < h.get_by_label("Done").rect().top();
    assert!(!in_view(&h));
    for _ in 0..10 {
        press(&mut h, Modifiers::NONE, Key::ArrowDown);
    }
    assert!(in_view(&h) && h.get_by_label("Done").rect().bottom() < 400.0);
}

#[test]
fn only_exactly_the_keys_named_do_something() {
    let mut h = chat([1100.0, 700.0]);
    // AltGr, which writes letters on many keyboards, arrives as Ctrl with Alt.
    for (modifiers, key) in
        [(CTRL | Modifiers::ALT, Key::N), (CTRL | Modifiers::ALT, Key::O), (Modifiers::SHIFT, Key::F6), (Modifiers::NONE, Key::ArrowDown)]
    {
        press(&mut h, modifiers, key);
        assert_focused(&h, "Message");
        assert_eq!(h.state().selected_room(), Some("design"));
    }
    // A key that is a command does not act on what is being written as well.
    h.get_by_label("Message").type_text("hello");
    settle(&mut h);
    press(&mut h, Modifiers::NONE, Key::Home);
    // As a PC sends it. A text box by itself would take it to mean: delete the rest of the line.
    press(&mut h, CTRL | Modifiers::CTRL, Key::K);
    h.get_by_label(BOX);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(h.get_by_label("Message").value().as_deref(), Some("hello"));
    press(&mut h, CTRL, Key::O);
    assert_focused(&h, "Path of the file to attach");
}

#[test]
fn signed_out_the_keys_do_nothing() {
    let mut h = chat([1100.0, 700.0]);
    apply(&mut h, Update::SignedOut);
    press(&mut h, CTRL, Key::K);
    assert!(h.query_by_label(BOX).is_none());
}
