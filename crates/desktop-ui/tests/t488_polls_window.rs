//! T488 in the window: a poll is written and asked, and stands in the conversation as its question with choices to press; a choice
//! counts at once and can be taken back; who chose what shows where the poll says so; and it is closed after a question.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::polls::{NewPoll, Poll, Polls};
use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

type Harnessed = Harness<'static, Window>;

fn poll(cursor: u64) -> Poll {
    let choices = vec![("Monday".into(), 2), ("Friday".into(), 1)];
    Poll { cursor, question: "Which day?".into(), choices, several: false, named: true, closed: false, may_close: true, people: 3, mine: 0 }
}

fn told(polls: Vec<Poll>, names: &[(u8, &str)]) -> Update {
    Update::Polls { room: "general".into(), polls: Polls { polls, names: names.iter().map(|(of, person)| (*of, (*person).into())).collect() } }
}

/// Ana's own poll is message 1 of the room.
fn window(size: [f32; 2], polls: Vec<Poll>) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let line = |cursor, author: &str, html: &str| Shown::Line(Line { cursor, author: author.into(), html: html.into(), edited: false });
    let shown = vec![line(1, ANA, "<p>Poll: Which day?</p>"), line(2, BO, "<p>Hello</p>")];
    for update in [
        Update::SignedIn { email: ANA.into(), rooms: vec!["general".into()] },
        Update::PollsOffered(true),
        told(polls, &[]),
        Update::Snapshot { room: "general".into(), shown },
    ] {
        h.state_mut().apply(update);
    }
    h.run();
    if size[0] < 600.0 {
        assert!(h.state_mut().open_notified("general"));
        h.run();
    }
    h
}

fn tell(h: &mut Harnessed, update: Update) {
    h.state_mut().apply(update);
    h.run();
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn key(h: &mut Harnessed, key: Key) {
    h.key_press(key);
    h.run();
}

fn asked(h: &mut Harnessed) -> Vec<Command> {
    let of = |action| match action {
        Action::Room(command @ (Command::PostPoll { .. } | Command::Vote { .. } | Command::ClosePoll { .. } | Command::PollNames { .. })) => {
            Some(command)
        }
        _ => None,
    };
    h.state_mut().take_actions().into_iter().filter_map(of).collect()
}

fn write(h: &mut Harnessed, label: &str, text: &str) {
    let edit = h.get_by_label(label);
    edit.focus();
    edit.type_text(text);
    h.run();
}

fn vote(choices: u16) -> Vec<Command> {
    vec![Command::Vote { room: "general".into(), cursor: 1, choices }]
}

#[test]
fn a_poll_is_written_and_asked() {
    for size in [[1100.0, 800.0], [390.0, 760.0]] {
        let mut h = window(size, Vec::new());
        let button = h.get_by_label("Poll");
        button.focus();
        h.run();
        key(&mut h, Key::Enter);
        assert!(h.get_by_label("Question").accesskit_node().is_focused());
        press(&mut h, "Ask it");
        assert!(h.query_by_label("Write a question.").is_some() && asked(&mut h).is_empty());
        write(&mut h, "Question", "  Which day? ");
        write(&mut h, "Choice 1", "Monday");
        press(&mut h, "Ask it");
        assert!(h.query_by_label("Write 2 to 10 choices.").is_some() && asked(&mut h).is_empty());
        // By keyboard: Enter goes on to the next choice, and makes one after the last.
        h.get_by_label("Choice 1").focus();
        h.run();
        key(&mut h, Key::Enter);
        assert!(h.get_by_label("Choice 2").accesskit_node().is_focused());
        write(&mut h, "Choice 2", "Tuesday");
        key(&mut h, Key::Enter);
        assert!(h.get_by_label("Choice 3").accesskit_node().is_focused());
        press(&mut h, "Add a choice");
        write(&mut h, "Choice 4", "Friday");
        press(&mut h, "Everybody here can see who chose what");
        if size[0] < 600.0 {
            assert!(h.get_by_label("Ask it").rect().height() >= 44.0);
        }
        press(&mut h, "Ask it");
        let choices = ["Monday", "Tuesday", "Friday"].map(String::from).into();
        let poll = NewPoll { question: "Which day?".into(), choices, several: false, named: true };
        assert_eq!(asked(&mut h), [Command::PostPoll { room: "general".into(), poll }]);

        // It stays until the server has it: neither Esc nor a second press does anything meanwhile.
        key(&mut h, Key::Escape);
        press(&mut h, "Ask it");
        assert!(asked(&mut h).is_empty());
        tell(&mut h, Update::PollPosted(Err("Not now.".into())));
        assert!(h.query_by_label("Not now.").is_some() && h.get_by_label("Question").value().unwrap().contains("Which day?"));
        press(&mut h, "Ask it");
        assert_eq!(asked(&mut h).len(), 1);
        tell(&mut h, Update::PollPosted(Ok(())));
        assert!(h.query_by_label("Ask a poll").is_none() && h.state().announcement() == Some("The poll is asked."));
        press(&mut h, "Poll");
        key(&mut h, Key::Escape);
        assert!(h.query_by_label("Ask a poll").is_none() && h.get_by_label("Poll").accesskit_node().is_focused());
    }
}

#[test]
fn a_choice_counts_at_once_and_can_be_taken_back() {
    for size in [[1100.0, 800.0], [390.0, 760.0]] {
        let mut h = window(size, vec![poll(1)]);
        assert!(h.query_by_label("Which day?").is_some() && h.query_by_label("Poll: Which day?").is_none());
        let friday = h.get_by_label("Friday, 1 vote");
        assert!(size[0] > 600.0 || friday.rect().height() >= 44.0);
        friday.focus();
        h.run();
        key(&mut h, Key::Space);
        assert_eq!(asked(&mut h), vote(0b10));
        assert!(h.query_by_label_contains("4 people voted").is_some());
        press(&mut h, "Monday, 2 votes");
        assert_eq!(asked(&mut h), vote(0b01));
        assert!(h.query_by_label("Friday, 1 vote").is_some(), "one choice at a time");
        press(&mut h, "Monday, 3 votes");
        assert_eq!(asked(&mut h), vote(0));
        assert!(h.query_by_label_contains("3 people voted").is_some());
        // The server's word stands.
        tell(&mut h, told(vec![Poll { mine: 0b10, ..poll(1) }], &[]));
        assert!(h.get_by_label("Friday, 1 vote").accesskit_node().toggled().is_some_and(|on| on == egui::accesskit::Toggled::True));

        tell(&mut h, told(vec![Poll { several: true, mine: 0b10, ..poll(1) }], &[]));
        press(&mut h, "Monday, 2 votes");
        assert_eq!(asked(&mut h), vote(0b11));
        press(&mut h, "Friday, 1 vote");
        assert_eq!(asked(&mut h), vote(0b01));

        tell(&mut h, told(vec![Poll { closed: true, may_close: false, ..poll(1) }], &[]));
        assert!(h.get_by_label("Friday, 1 vote").accesskit_node().is_disabled() && h.query_by_label("Close poll").is_none());
        tell(&mut h, Update::PollFailed("That poll is closed.".into()));
        assert!(h.query_by_label_contains("That poll is closed.").is_some());
    }
}

#[test]
fn who_chose_what_and_the_end() {
    let mut h = window([1100.0, 800.0], vec![poll(1)]);
    press(&mut h, "Who chose what");
    let names = |cursor| Command::PollNames { room: "general".into(), cursor };
    assert_eq!(asked(&mut h), [names(Some(1))]);
    tell(&mut h, told(vec![poll(1)], &[(0, BO), (0, "cy@example.org"), (1, "di@example.org")]));
    assert!(h.query_by_label("bo@example.org, cy@example.org").is_some() && h.query_by_label("di@example.org").is_some());
    press(&mut h, "Who chose what");
    assert_eq!(asked(&mut h), [names(None)]);
    assert!(h.query_by_label("di@example.org").is_none());

    // The names of one poll never stand in another.
    press(&mut h, "Who chose what");
    let other = Poll { question: "Which place?".into(), ..poll(2) };
    tell(&mut h, told(vec![poll(1), other], &[(1, "di@example.org")]));
    assert!(h.query_by_label("di@example.org").is_some());
    let buttons: Vec<_> = h.get_all_by_label("Who chose what").collect();
    buttons.last().unwrap().click();
    h.run();
    assert!(asked(&mut h).contains(&names(Some(2))) && h.query_by_label("di@example.org").is_none());
    tell(&mut h, told(vec![poll(1)], &[]));

    // A poll cannot be changed as another message can, and it closes only after a question.
    press(&mut h, "Which day?");
    assert!(h.query_by_label("Delete").is_some() && h.query_by_label("Edit").is_none());
    press(&mut h, "Close poll");
    assert!(h.get_by_label("Keep open").accesskit_node().is_focused() && asked(&mut h).is_empty());
    key(&mut h, Key::Escape);
    assert!(h.get_by_label("Close poll").accesskit_node().is_focused());
    press(&mut h, "Close poll");
    press(&mut h, "Keep open");
    assert!(asked(&mut h).is_empty());
    press(&mut h, "Close poll");
    press(&mut h, "Close it");
    assert_eq!(asked(&mut h), [Command::ClosePoll { room: "general".into(), cursor: 1 }]);

    tell(&mut h, told(vec![Poll { named: false, may_close: false, ..poll(1) }], &[]));
    assert!(h.query_by_label("Who chose what").is_none() && h.query_by_label("Close poll").is_none());
    assert!(h.query_by_label_contains("nobody here sees who chose what").is_some());
}
