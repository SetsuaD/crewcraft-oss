//! T575: the size of text and buttons, chosen in the window or with the keys: it shows at once, the app is told what to keep,
//! and at 200 % the window can still be used.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_client_core::work_hours::AllHours;
use crewcraft_desktop_ui::appearance::{Appearance, Choice, SIZES};
use crewcraft_desktop_ui::quiet::QuietTimes;
use crewcraft_desktop_ui::{Clock, Update, Window, fonts};
use crewcraft_proto::presence::{Choice::Automatic, Presence, Shown as Own, State};
use crewcraft_ui_model::DeviceChoice;
use egui::accesskit::Role;
use egui::{Context, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const COMPUTER: [f32; 2] = [1280.0, 760.0];
const PHONE: [f32; 2] = [390.0, 760.0];
const WORDS: &str = "The delivery comes on Thursday.";
const COMMAND: Modifiers = Modifiers::CTRL.plus(Modifiers::COMMAND);

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

/// The chat in a window of `size` points of the screen, drawn `percent` large.
fn chat(size: [f32; 2], percent: u16) -> Harness<'static, Window> {
    let choice = Choice { size: Some(percent), ..Choice::default() };
    let mut window = Window::new();
    let look = Appearance::default().chosen(&choice);
    window.offer_colors(Appearance::default(), choice);
    window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["plans".into()] });
    let line = Line { cursor: 2, author: "bo@example.org".into(), html: format!("<p>{WORDS}</p>"), edited: false };
    window.apply(Update::Snapshot { room: "plans".into(), shown: vec![Shown::Line(line)] });
    let mut h = Harness::builder()
        .with_size(vec2(size[0], size[1]) * 100.0 / f32::from(percent))
        .with_context_setup(move |ctx: &Context| {
            ctx.set_fonts(fonts());
            look.install(ctx);
        })
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    settle(&mut h);
    h
}

fn press(h: &mut Harness<'_, Window>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    settle(h);
}

fn kept(h: &mut Harness<'_, Window>) -> Option<u16> {
    h.state_mut().take_colors().and_then(|choice| choice.size)
}

/// The app is told that the person has no size of their own any more (T583).
fn usual_again(h: &mut Harness<'_, Window>) -> bool {
    h.state_mut().take_colors().is_some_and(|choice| choice.size.is_none())
}

fn drawn(h: &Harness<'_, Window>) -> f32 {
    h.ctx.zoom_factor()
}

#[test]
fn the_keys_change_the_size_say_it_and_stop_at_both_ends() {
    let mut h = chat(COMPUTER, 100);
    press(&mut h, COMMAND, Key::Plus);
    let larger = drawn(&h);
    assert!(larger > 1.0);
    let first = kept(&mut h).unwrap();
    assert!(h.state().announcement().unwrap().contains(&format!("{first} %")));
    // Plus is typed with Shift on many keyboards, and is the key of the equals sign on others.
    press(&mut h, COMMAND.plus(Modifiers::SHIFT), Key::Plus);
    let with_shift = drawn(&h);
    press(&mut h, COMMAND, Key::Equals);
    assert!(with_shift > larger && drawn(&h) > with_shift);
    for _ in SIZES {
        press(&mut h, COMMAND, Key::Plus);
    }
    assert_eq!(kept(&mut h), SIZES.last().copied());
    assert!(h.state().announcement().unwrap().contains("the largest"));
    for _ in SIZES {
        press(&mut h, COMMAND, Key::Minus);
    }
    assert_eq!(kept(&mut h), SIZES.first().copied());
    assert!(drawn(&h) < 1.0);
    // AltGr writes other characters with these keys.
    press(&mut h, COMMAND.plus(Modifiers::ALT), Key::Num0);
    assert_eq!(kept(&mut h), None);
    press(&mut h, COMMAND, Key::Num0);
    assert_eq!((usual_again(&mut h), drawn(&h)), (true, 1.0));
}

#[test]
fn the_dialog_changes_it_with_the_focus_on_the_button() {
    for size in [COMPUTER, PHONE] {
        let mut h = chat(size, 100);
        if size == PHONE {
            h.get_by_label("Account").click();
            settle(&mut h);
        }
        h.get_by_role_and_label(Role::Button, "Display").click();
        settle(&mut h);
        h.get_by_role_and_label(Role::Button, "Larger").focus();
        settle(&mut h);
        press(&mut h, Modifiers::NONE, Key::Enter);
        press(&mut h, Modifiers::NONE, Key::Enter);
        assert!(h.get_by_role_and_label(Role::Button, "Larger").is_focused());
        let percent = kept(&mut h).unwrap();
        assert!(percent > 100 && drawn(&h) > 1.0);
        h.get_by_label(&format!("Size of text and buttons: {percent} %."));
        // The keys work with the dialog open, which then says the size itself.
        press(&mut h, COMMAND, Key::Minus);
        assert!(kept(&mut h).unwrap() < percent && h.state().announcement().is_none_or(|said| !said.contains('%')));
        h.get_by_role_and_label(Role::Button, "Usual size").click();
        settle(&mut h);
        assert_eq!((usual_again(&mut h), drawn(&h)), (true, 1.0));
        // Nothing said how large this device is set to show text.
        h.get_by_label("Size of text and buttons: 100 %.");
    }
}

#[test]
fn the_commands_do_it_and_the_list_of_keys_names_it() {
    let mut h = chat(COMPUTER, 100);
    press(&mut h, COMMAND, Key::K);
    h.get_by_label("Room, person or command").type_text("text larger");
    settle(&mut h);
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(kept(&mut h).unwrap() > 100);
    press(&mut h, Modifiers::NONE, Key::F1);
    assert_eq!(h.query_all_by_label("Make text and buttons larger").count(), 1);
}

#[test]
fn at_twice_the_size_the_conversation_and_every_control_of_the_dialog_are_there() {
    for size in [COMPUTER, [1040.0, 720.0], PHONE] {
        let mut h = chat(size, 200);
        let window = h.ctx.content_rect();
        // Where the wide layout has no place for the conversation, the window has a phone's: one thing at a time.
        if h.query_by_label(WORDS).is_none() {
            h.get_by_role_and_label(Role::Button, "plans").click();
            settle(&mut h);
        }
        for shown in [h.get_by_label(WORDS).rect(), h.get_by_role_and_label(Role::Button, "Send").rect()] {
            assert!(window.contains_rect(shown), "{size:?} {shown:?}");
        }
        press(&mut h, COMMAND, Key::K);
        h.get_by_label("Room, person or command").type_text("theme");
        settle(&mut h);
        press(&mut h, Modifiers::NONE, Key::Enter);
        tab_through(&mut h, &["Smaller", "Larger", "Usual size", "Done"], &format!("{size:?}"));
    }
}

/// Tab through a dialog: what has the focus is in sight, and each of `names` gets it.
fn tab_through(h: &mut Harness<'_, Window>, names: &[&str], what: &str) {
    let window = h.ctx.content_rect();
    let mut left = names.to_vec();
    for _ in 0..40 {
        h.key_press(Key::Tab);
        settle(h);
        left.retain(|name| {
            let met = h.query_all_by_label(name).find(|node| node.is_focused()).map(|node| node.rect());
            if let Some(rect) = met {
                assert!(window.contains_rect(rect), "{what}: {name} at {rect:?}");
            }
            met.is_none()
        });
    }
    assert!(left.is_empty(), "{what}: nothing got to {left:?}");
}

#[test]
fn the_last_buttons_of_the_long_dialogs_can_be_reached_at_twice_the_size() {
    for size in [[1000.0, 700.0], PHONE] {
        let mut h = chat(size, 200);
        let own = Own { state: State::Available, text: String::new(), until_ms: 0 };
        let now = Presence { choice: Automatic, own, people: Vec::new(), absence: None, absent: Vec::new() };
        let window = h.state_mut();
        window.set_clock(Clock { now_ms: || 1_798_000_000_000, offset_seconds: |_| 0 });
        window.set_quiet_times(QuietTimes::default());
        window.set_sound_choice(DeviceChoice::default());
        for update in [
            Update::PresenceOffered(true),
            Update::Presence(Some(now)),
            Update::AbsencesOffered(true),
            Update::WorkHoursOffered(true),
            Update::WorkHours(AllHours { own: None, people: Vec::new() }),
            Update::PollsOffered(true),
            Update::FeedbackOffered(true),
        ] {
            window.apply(update);
        }
        settle(&mut h);
        for (words, last) in [
            ("set your status", &["Save", "Cancel", "Out of office...", "Working hours..."][..]),
            ("out of office", &["Save", "Cancel"]),
            ("working hours", &["Save", "Cancel"]),
            ("quiet hours", &["Pause for 1 hour", "Done"]),
            ("ask a poll", &["Ask it", "Cancel"]),
            ("feedback", &["Send it", "Cancel"]),
            ("choose the microphone", &["Done"]),
        ] {
            press(&mut h, COMMAND, Key::K);
            h.get_by_label("Room, person or command").type_text("plans");
            settle(&mut h);
            press(&mut h, Modifiers::NONE, Key::Enter);
            press(&mut h, COMMAND, Key::K);
            h.get_by_label("Room, person or command").type_text(words);
            settle(&mut h);
            press(&mut h, Modifiers::NONE, Key::Enter);
            tab_through(&mut h, last, &format!("{size:?} {words}"));
            press(&mut h, Modifiers::NONE, Key::Escape);
        }
    }
}

#[test]
fn the_keys_work_before_anybody_signed_in() {
    let mut window = Window::new();
    window.offer_colors(Appearance::default(), Choice::default());
    let mut h = Harness::builder()
        .with_size(COMPUTER)
        .with_context_setup(|ctx: &Context| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    settle(&mut h);
    press(&mut h, COMMAND, Key::Plus);
    assert!(drawn(&h) > 1.0 && kept(&mut h).is_some());
}

#[test]
fn the_buttons_above_the_message_box_are_one_row_that_follows_the_focus() {
    let mut h = chat(PHONE, 200);
    h.state_mut().apply(Update::PollsOffered(true));
    settle(&mut h);
    h.get_by_role_and_label(Role::Button, "plans").click();
    settle(&mut h);
    let place = |h: &Harness<'_, Window>, name: &str| h.get_by_role_and_label(Role::Button, name).rect();
    assert_eq!(place(&h, "Attach file").top(), place(&h, "Poll").top());
    let window = h.ctx.content_rect();
    assert!(!window.contains_rect(place(&h, "Poll")));
    tab_through(&mut h, &["Attach file", "Format", "Poll"], "above the message box");
    // And back to the first one, which the last one scrolled away.
    h.get_by_role_and_label(Role::Button, "Poll").focus();
    settle(&mut h);
    assert!(!window.contains_rect(place(&h, "Attach file")));
    for _ in 0..6 {
        if !h.get_by_role_and_label(Role::Button, "Attach file").is_focused() {
            press(&mut h, Modifiers::SHIFT, Key::Tab);
        }
    }
    assert!(h.get_by_role_and_label(Role::Button, "Attach file").is_focused());
    assert!(window.contains_rect(place(&h, "Attach file")));
}

#[test]
fn a_low_window_opens_the_room_that_was_open() {
    let mut h = chat(COMPUTER, 100);
    h.get_by_role_and_label(Role::Button, "plans").click();
    settle(&mut h);
    h.set_size(vec2(640.0, 380.0));
    settle(&mut h);
    assert!(h.query_by_label("< Chats").is_some() && h.query_by_label(WORDS).is_some());
}
