//! T485 in the window: under each message of the person that is the last one somebody has read stands who that is, and the
//! dialog of their status turns it on and off.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::presence::{Choice, Presence, Shown as Person, State};
use crewcraft_client_core::receipts::Receipts;
use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DI: &str = "di@example.org";

type Harnessed = Harness<'static, Window>;

/// Ana's room `general`: 1 and 2 are hers, 3 is Bo's, 4 is her reply in a thread, 5 is hers.
fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let line = |cursor, author: &str| Shown::Line(Line { cursor, author: author.into(), html: format!("<p>message {cursor}</p>"), edited: false });
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into(), "other".into()] });
    h.state_mut().apply(Update::PresenceOffered(true));
    h.state_mut().apply(Update::ReceiptsOffered(true));
    let shown = [(1, ANA), (2, ANA), (3, BO), (4, ANA), (5, ANA)].map(|(cursor, author)| line(cursor, author)).to_vec();
    h.state_mut().apply(Update::Snapshot { room: "general".into(), shown });
    h.state_mut().apply(Update::Threads { room: "general".into(), parents: vec![(4, 3)] });
    h.run();
    // A phone shows the rooms first.
    if h.query_by_label("Message").is_none() {
        h.get_by_label("general").click();
        h.run();
    }
    h
}

fn read(h: &mut Harnessed, room: &str, people: &[(&str, u64)]) {
    let people = people.iter().map(|(person, through)| ((*person).to_owned(), *through)).collect();
    h.state_mut().apply(Update::Receipts { room: room.into(), receipts: Receipts { on: true, people } });
    h.run();
}

/// The words, each with the number of the message it stands under.
fn seen(h: &Harnessed) -> Vec<(u64, String)> {
    let tops: Vec<(u64, f32)> = [1, 2, 3, 5].map(|n| (n, h.get_by_label(&format!("message {n}")).rect().top())).to_vec();
    let under = |top: f32| tops.iter().rev().find(|(_, message)| *message < top).unwrap().0;
    let words = h.query_all_by_label_contains("Seen").map(|node| {
        let text = node.accesskit_node().value().or_else(|| node.accesskit_node().label());
        (under(node.rect().top()), text.unwrap_or_default())
    });
    let mut found: Vec<_> = words.collect();
    found.sort();
    found
}

fn words(found: &[(u64, &str)]) -> Vec<(u64, String)> {
    found.iter().map(|(message, words)| (*message, (*words).to_owned())).collect()
}

#[test]
fn a_message_says_who_has_read_up_to_it() {
    for size in [[1100.0, 800.0], [390.0, 800.0]] {
        let mut h = window(size);
        assert!(seen(&h).is_empty());
        read(&mut h, "general", &[(BO, 0), (CY, 0)]);
        assert!(seen(&h).is_empty(), "nobody has read anything");
        // Cy read Bo's message and Ana's reply to it; the last one of hers in the conversation before them is 2.
        read(&mut h, "general", &[(BO, 1), (CY, 4)]);
        assert_eq!(seen(&h), words(&[(1, "Seen by bo@example.org"), (2, "Seen by cy@example.org")]));
        read(&mut h, "general", &[(BO, 5), (CY, 9)]);
        assert_eq!(seen(&h), words(&[(5, "Seen by bo@example.org and cy@example.org")]));
        read(&mut h, "general", &[(BO, 5), (CY, 9), (DI, 5)]);
        assert_eq!(seen(&h), words(&[(5, "Seen by bo@example.org and 2 others")]));
        // Long names go on in the next line.
        let long = ["a", "b"].map(|name| format!("somebody.with-a-long-name.{name}@example.org"));
        read(&mut h, "general", &[(&long[0], 5), (&long[1], 5)]);
        let line = h.get_by_label_contains("Seen by").rect();
        assert!(line.left() >= 0.0 && line.right() <= size[0], "{line:?}");
        h.state_mut().apply(Update::Directs { offered: true, labels: BTreeMap::from([("general".into(), BO.into())]) });
        read(&mut h, "general", &[(BO, 2)]);
        assert_eq!(seen(&h), words(&[(2, "Seen")]), "there is only one other");
        read(&mut h, "other", &[(BO, 2)]);
        assert!(seen(&h).is_empty(), "it is another room");
    }
}

#[test]
fn the_status_dialog_turns_it_off() {
    let mut h = window([1100.0, 800.0]);
    let own = Person { state: State::Available, text: String::new(), until_ms: 0 };
    h.state_mut().apply(Update::Presence(Some(Presence { choice: Choice::Automatic, own, people: Vec::new(), absence: None, absent: Vec::new() })));
    read(&mut h, "general", &[]);
    let sent = |h: &mut Harnessed| {
        let actions = h.state_mut().take_actions();
        actions
            .into_iter()
            .filter_map(|action| if let Action::Room(Command::SetReceipts { on }) = action { Some(on) } else { None })
            .collect::<Vec<_>>()
    };
    let save = |h: &mut Harnessed, change: bool| {
        h.get_by_label("Status: Available").click();
        h.run();
        if change {
            h.get_by_label_contains("Read receipts").click();
            h.run();
        }
        h.get_by_label("Save").click();
        h.run();
        h.state_mut().apply(Update::StatusSet(Ok(())));
        h.run();
        sent(h)
    };
    assert!(save(&mut h, false).is_empty(), "nothing was changed");
    assert_eq!(save(&mut h, true), [false]);
    h.state_mut().apply(Update::Receipts { room: "general".into(), receipts: Receipts::default() });
    assert!(save(&mut h, false).is_empty(), "it is off already");
    assert_eq!(save(&mut h, true), [true]);
}
