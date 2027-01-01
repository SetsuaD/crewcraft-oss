//! T516 in the window: a reply in a thread can be reacted to, reported, deleted and given other words there, as a message
//! in the conversation can; what is chosen in one pane is not chosen in the other; and the keyboard stays in the thread.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::polls::{Poll, Polls};
use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, NewerApp, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::{Key, Rect};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "general";
const WIDE: [f32; 2] = [1200.0, 900.0];
const PHONE: [f32; 2] = [390.0, 800.0];

type Harnessed = Harness<'static, Window>;

/// Bo's plan is message 1; 2 is Ana's reply to it and 3 is Bo's. The thread is open.
fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let line = |cursor, author: &str, text: &str| Shown::Line(Line { cursor, author: author.into(), html: format!("<p>{text}</p>"), edited: false });
    for update in [
        Update::SignedIn { email: ANA.into(), rooms: vec![ROOM.into()] },
        Update::ReportsOffered(true),
        Update::Snapshot { room: ROOM.into(), shown: vec![line(1, BO, "the plan"), line(2, ANA, "my reply"), line(3, BO, "his reply")] },
        Update::Threads { room: ROOM.into(), parents: vec![(2, 1), (3, 1)] },
    ] {
        h.state_mut().apply(update);
    }
    h.run();
    if size[0] < 600.0 {
        assert!(h.state_mut().open_notified(ROOM));
        h.run();
    }
    press(&mut h, "2 replies");
    h.state_mut().take_actions();
    h
}

/// Where what is called `label` is, from the left.
fn places(h: &Harnessed, label: &str) -> Vec<Rect> {
    let mut places: Vec<_> = h.query_all_by_label(label).map(|node| node.rect()).collect();
    places.sort_by(|a, b| a.left().total_cmp(&b.left()));
    places
}

/// Where the thread begins.
fn thread(h: &Harnessed) -> f32 {
    h.get_by_label("Close thread").rect().right() - 340.0
}

#[track_caller]
fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

/// Move to the control called `label` and press Enter.
#[track_caller]
fn enter(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
}

#[track_caller]
fn assert_focused(h: &Harnessed, label: &str) {
    assert!(h.query_all_by_label(label).any(|node| node.accesskit_node().is_focused()), "{label} has no focus");
}

fn commands(h: &mut Harnessed) -> Vec<Command> {
    let commands = |action| match action {
        Action::Room(command) => Some(command),
        _ => None,
    };
    h.state_mut().take_actions().into_iter().filter_map(commands).collect()
}

/// Begin a reply.
fn write(h: &mut Harnessed, text: &str) {
    h.get_by_label("Reply in thread").focus();
    h.run();
    h.get_by_label("Reply in thread").type_text(text);
    h.run();
}

/// The thread's button is not cut off by what is under the thread.
#[track_caller]
fn fits(h: &Harnessed, button: &str) {
    let (button, under) = (h.get_by_label(button).rect(), h.get_by_label("Attach file").rect());
    assert!(button.bottom() <= under.top(), "{button:?} {under:?}");
}

/// What the thread's box holds.
fn written(h: &Harnessed, label: &str) -> String {
    h.get_by_label(label).accesskit_node().value().unwrap_or_default()
}

#[test]
fn a_reply_has_the_buttons_of_a_message_and_the_keyboard_stays_in_the_thread() {
    for size in [WIDE, PHONE] {
        let mut h = window(size);
        enter(&mut h, "his reply");
        for not in ["Reply", "Quote", "Edit", "Delete"] {
            assert!(h.query_by_label(not).is_none(), "{not}");
        }
        enter(&mut h, "Like");
        assert_eq!(commands(&mut h), [Command::React { room: ROOM.into(), target: 3, reaction: 1.into(), on: true }]);
        assert_focused(&h, "his reply");

        h.key_press(Key::Enter);
        h.run();
        enter(&mut h, "Report");
        assert_focused(&h, "What is wrong with it? (optional)");
        press(&mut h, "Send report");
        assert_eq!(commands(&mut h), [Command::Report { room: ROOM.into(), target: 3, reason: String::new() }]);
        h.state_mut().apply(Update::Reported(Ok(())));
        h.run();
        assert_focused(&h, "Report");

        // Deleting asks first; then the reply box is next.
        enter(&mut h, "my reply");
        assert!(h.query_by_label("Report").is_none(), "nobody reports their own");
        enter(&mut h, "Delete");
        assert_focused(&h, "Keep");
        h.key_press(Key::Enter);
        h.run();
        assert_focused(&h, "Delete");
        assert_eq!(commands(&mut h), []);
        enter(&mut h, "Delete");
        press(&mut h, "Delete");
        assert_eq!(commands(&mut h), [Command::Delete { room: ROOM.into(), target: 2 }]);
        assert_focused(&h, "Reply in thread");
    }
}

#[test]
fn whoever_may_delete_what_others_wrote_can_in_a_thread_too_and_nobody_in_an_archived_room() {
    let mut h = window(WIDE);
    h.state_mut().apply(Update::Moderates { room: ROOM.into(), may: true });
    h.run();
    press(&mut h, "his reply");
    enter(&mut h, "Delete");
    h.get_by_label("Delete this message for everyone?");
    // Esc answers the question, and the thread stays.
    h.key_press(Key::Escape);
    h.run();
    assert_focused(&h, "Delete");
    // The right to is taken away while it is asked.
    enter(&mut h, "Delete");
    h.state_mut().apply(Update::Moderates { room: ROOM.into(), may: false });
    h.run();
    assert!(h.query_by_label("Delete").is_none());
    assert_focused(&h, "his reply");

    h.state_mut().apply(Update::Archive { room: ROOM.into(), times: Vec::new() });
    h.run();
    for not in ["Like", "Report", "Delete", "Pin message"] {
        assert!(h.query_by_label(not).is_none(), "{not}");
    }
    h.get_by_label("Save message");
}

#[test]
fn a_message_is_chosen_in_the_pane_where_it_was_pressed() {
    let mut h = window(WIDE);
    let edge = thread(&h);
    // The plan is in both.
    let [left, right] = places(&h, "the plan")[..] else { panic!("not in both") };
    assert!(left.left() < edge && right.left() > edge);
    let click = |h: &mut Harnessed, at: Rect| {
        h.hover_at(at.center());
        h.step();
        h.drag_at(at.center());
        h.step();
        h.drop_at(at.center());
        h.run();
    };
    click(&mut h, right);
    let [likes] = places(&h, "Like")[..] else { panic!("not in one") };
    assert!(likes.left() > edge && h.query_by_label("Reply").is_none());
    let left = places(&h, "the plan")[0];
    click(&mut h, left);
    let [likes] = places(&h, "Like")[..] else { panic!("not in one") };
    assert!(likes.left() < edge && h.query_by_label("Reply").is_some());
    let right = places(&h, "the plan")[1];
    click(&mut h, right);
    let [likes] = places(&h, "Like")[..] else { panic!("not in one") };
    assert!(likes.left() > edge, "chosen there again, not put away");

    // What was asked in the thread is gone with it, and focus goes back to the conversation.
    press(&mut h, "my reply");
    press(&mut h, "Delete");
    press(&mut h, "Close thread");
    assert!(h.query_by_label("Delete this message?").is_none());
    assert_focused(&h, "2 replies");
    press(&mut h, "2 replies");
    assert!(h.query_by_label("Delete").is_none(), "chosen before");

    // Also when who is in the room takes its place: Esc closes that, and not a question that nobody sees.
    press(&mut h, "my reply");
    press(&mut h, "Delete");
    h.state_mut().apply(Update::MembersOffered(true));
    h.run();
    press(&mut h, "Members");
    h.get_by_label("Close members");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Close members").is_none());
}

#[test]
fn a_reply_gets_other_words_in_the_threads_box() {
    for size in [WIDE, PHONE] {
        let mut h = window(size);
        fits(&h, "Send reply");
        write(&mut h, "half a thought");
        press(&mut h, "my reply");
        enter(&mut h, "Edit");
        assert_focused(&h, "Editing your message");
        assert_eq!(written(&h, "Editing your message"), "my reply");
        h.get_by_label("Editing your message").type_text("!");
        h.run();
        fits(&h, "Save");
        press(&mut h, "Save");
        let asked = commands(&mut h);
        let [Command::Edit { room, target: 2, text }] = &asked[..] else { panic!("no edit: {asked:?}") };
        assert!(room == ROOM && text.contains('!') && text.contains("my reply"), "{text}");
        assert_eq!(written(&h, "Reply in thread"), "half a thought", "what was being written is there again");

        // Cancel, Esc and closing the thread leave the message as it is.
        for way in ["Cancel editing", "Esc", "Close thread"] {
            press(&mut h, "my reply");
            press(&mut h, "Edit");
            if way == "Esc" {
                h.key_press(if size == PHONE { Key::BrowserBack } else { Key::Escape });
                h.run();
            } else {
                press(&mut h, way);
            }
            if way == "Close thread" {
                press(&mut h, "2 replies");
            } else {
                assert_focused(&h, "Reply in thread");
            }
            assert_eq!(written(&h, "Reply in thread"), "half a thought", "{way}");
        }
        assert_eq!(commands(&mut h), []);
        // Sent now, it is a reply.
        press(&mut h, "Send reply");
        assert_eq!(commands(&mut h), [Command::Reply { room: ROOM.into(), parent: 1, text: "half a thought".into() }]);
    }
}

#[test]
fn words_that_were_not_saved_come_back_to_the_thread() {
    let back = |text: &str| Update::EditGivenBack { room: ROOM.into(), target: 2, text: text.into(), may_have_arrived: false };
    let mut h = window(WIDE);
    write(&mut h, "half a thought");
    h.state_mut().apply(back("new words"));
    h.run();
    assert_eq!(written(&h, "Editing your message"), "new words");
    assert_eq!(h.state().announcement(), Some("Your new wording is in the thread's message box."));
    // A reply that was not sent waits behind the edit.
    h.state_mut().apply(Update::GivenBack { room: ROOM.into(), parent: Some(1), text: "a reply".into(), may_have_arrived: false });
    h.run();
    assert_eq!(written(&h, "Editing your message"), "new words");
    press(&mut h, "Cancel editing");
    assert_eq!(written(&h, "Reply in thread"), "a reply\nhalf a thought");
    // The person has gone on to something else, which keeps the focus.
    h.get_by_label("Message").focus();
    h.run();
    h.state_mut().apply(back("new words"));
    h.run();
    assert_eq!(written(&h, "Editing your message"), "new words");
    assert_focused(&h, "Message");
    // The box is taken now, so the next one is in the room's; there it is without the thread, too.
    h.state_mut().apply(back("other words"));
    h.run();
    press(&mut h, "Close thread");
    h.get_by_label("Editing your message");
    assert_eq!(written(&h, "Message"), "other words");
}

#[test]
fn a_poll_is_answered_from_its_thread() {
    for size in [WIDE, PHONE] {
        let mut h = window(size);
        let choices = vec![("Monday".into(), 2), ("Friday".into(), 1)];
        let poll = Poll {
            cursor: 1,
            question: "Which day?".into(),
            choices,
            several: false,
            named: true,
            closed: false,
            may_close: true,
            people: 3,
            mine: 0,
        };
        h.state_mut().apply(Update::PollsOffered(true));
        h.state_mut().apply(Update::Polls { room: ROOM.into(), polls: Polls { polls: vec![poll], names: Vec::new() } });
        h.run();
        // Whether to close it is asked in the conversation.
        if size == WIDE {
            press(&mut h, "Close poll");
            press(&mut h, "Keep open");
        }
        assert_eq!(places(&h, "Close poll").len(), usize::from(size == WIDE));
        let last = h.query_all_by_label("Friday, 1 vote").max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()));
        last.unwrap().click();
        h.run();
        assert_eq!(commands(&mut h), [Command::Vote { room: ROOM.into(), cursor: 1, choices: 2 }]);
    }
}

#[test]
fn an_update_offers_the_reply_behind_an_edit_to_copy() {
    let mut h = window(WIDE);
    write(&mut h, "half a thought");
    press(&mut h, "my reply");
    press(&mut h, "Edit");
    let newer = NewerApp { current: "2026.12.1".into(), newest: "2026.12.26".into(), required: true, link: String::new() };
    h.state_mut().apply(Update::AppVersion(Some(newer)));
    h.run();
    h.get_by_label("Copy unsent text").click();
    h.step();
    let copied = |command: &egui::OutputCommand| matches!(command, egui::OutputCommand::CopyText(text) if text == "my reply\n\nhalf a thought");
    assert!(h.output().platform_output.commands.iter().any(copied), "{:?}", h.output().platform_output.commands);
}
