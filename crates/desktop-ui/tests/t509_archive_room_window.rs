//! T509: archiving a room and restoring it in the Members pane, on a wide window and a phone, from the keyboard (rules 1,
//! 2 and 4 of the Craft accessibility standard), and what everybody who has the room open sees and hears of it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_ui_model::Command;
use egui::Key;
use egui::accesskit::{Live, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "general";
const QUESTION: &str = "Archive General chat? Everyone can still read and search it, but nobody can write in it until it is restored.";
const NOTE: &str = "This room is archived. Nobody can write in it.";

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn archived(h: &mut Harness<'_, Window>, rooms: &[&str]) {
    apply(h, Update::ArchivedRooms { offered: true, rooms: rooms.iter().map(|room| (*room).to_owned()).collect() });
}

/// Ana, signed in, with `general` (called General chat) and `plans` (called Plans).
fn chat(size: [f32; 2], offered: bool, away: &[&str]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::MembersOffered(true));
    let named = |room: &str, name: &str| (room.to_owned(), (name.to_owned(), String::new()));
    apply(&mut h, Update::RoomDetails { offered: true, details: BTreeMap::from([named(ROOM, "General chat"), named("plans", "Plans")]) });
    let rooms: BTreeSet<String> = away.iter().map(|room| (*room).to_owned()).collect();
    apply(&mut h, Update::ArchivedRooms { offered, rooms });
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms: vec![ROOM.into(), "plans".into()] });
    h.state_mut().take_actions();
    h
}

#[track_caller]
fn activate(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..80 {
        if h.query_by_label(label).is_some_and(|node| node.is_focused()) {
            h.key_press(Key::Enter);
            return settle(h);
        }
        h.key_press(Key::Tab);
        settle(h);
    }
    panic!("Tab did not reach {label:?}");
}

/// The Members pane open on `general`, where Ana has this role.
fn pane(size: [f32; 2], offered: bool, away: &[&str], mine: MemberRole, changes: Changes) -> Harness<'static, Window> {
    let mut h = chat(size, offered, away);
    if size == PHONE {
        activate(&mut h, "General chat");
        activate(&mut h, "Options");
    }
    activate(&mut h, "Members");
    let people = vec![(ANA.to_owned(), mine), (BO.to_owned(), MemberRole::Owner)];
    apply(&mut h, Update::Members { room: ROOM.into(), members: Members { mine, changes, more: false, people } });
    h.state_mut().take_actions();
    h
}

/// Whether the window asked for the room to be archived (`ARCHIVED`) or restored (empty) since the last look.
fn asked(h: &mut Harness<'_, Window>) -> Vec<String> {
    let commands = h.state_mut().take_actions().into_iter();
    let asked = commands.filter_map(|action| match action {
        Action::Room(Command::DescribeRoom { room, what: Detail::Archived, text }) if room == ROOM => Some(text),
        _ => None,
    });
    asked.collect()
}

fn shown(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

#[track_caller]
fn live(h: &Harness<'_, Window>, text: &str) {
    assert_eq!(h.get_by_label(text).accesskit_node().live(), Live::Polite, "{text:?} is said");
}

fn focused(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_by_role_and_label(Role::Button, label).is_some_and(|node| node.is_focused())
}

/// Whether something was announced about the room that is open.
fn told(h: &Harness<'_, Window>) -> bool {
    h.state().announcement().is_some_and(|said| said.starts_with("This room was"))
}

fn described(h: &mut Harness<'_, Window>) {
    apply(h, Update::RoomDescribed { room: ROOM.into(), what: Detail::Archived });
}

#[test]
fn an_admin_archives_the_room_after_a_question_and_restores_it() {
    for size in [DESKTOP, PHONE] {
        let mut h = pane(size, true, &[], MemberRole::Admin, Changes::Any);
        activate(&mut h, "Archive room");
        live(&h, QUESTION);
        assert!(asked(&mut h).is_empty(), "it asks first");
        assert!(focused(&h, "Cancel"), "the safe answer has the focus");
        h.key_press(Key::Enter);
        settle(&mut h);
        assert!(!shown(&h, QUESTION) && focused(&h, "Archive room") && asked(&mut h).is_empty());

        activate(&mut h, "Archive room");
        activate(&mut h, "Archive");
        assert_eq!(asked(&mut h), [ARCHIVED]);
        live(&h, "Archiving the room...");
        archived(&mut h, &[ROOM]);
        described(&mut h);
        live(&h, "The room is archived. Nobody can write in it until it is restored.");
        assert!(focused(&h, "Restore room"), "focus is where the button was");

        h.key_press(Key::Enter);
        settle(&mut h);
        assert_eq!(asked(&mut h), [""], "restoring takes nothing away, so it does not ask");
        live(&h, "Restoring the room...");
        archived(&mut h, &[]);
        described(&mut h);
        live(&h, "The room is restored. People can write in it again.");
        assert!(focused(&h, "Archive room"));
        assert!(!told(&h), "who did it is told once, in the pane");
    }
}

#[test]
fn esc_takes_the_question_away_before_it_closes_the_pane() {
    let mut h = pane(DESKTOP, true, &[], MemberRole::Owner, Changes::Any);
    activate(&mut h, "Archive room");
    h.key_press(Key::Escape);
    settle(&mut h);
    assert!(!shown(&h, QUESTION) && focused(&h, "Archive room"));
    h.key_press(Key::Escape);
    settle(&mut h);
    assert!(!shown(&h, "Archive room"));
}

#[test]
fn back_on_a_phone_takes_the_question_away_and_the_focus_to_its_button() {
    let mut h = pane(PHONE, true, &[], MemberRole::Owner, Changes::Any);
    activate(&mut h, "Archive room");
    h.key_press(Key::BrowserBack);
    settle(&mut h);
    assert!(!shown(&h, QUESTION) && focused(&h, "Archive room"));
}

#[test]
fn a_refusal_is_told_and_the_room_stays_as_it_was() {
    let mut h = pane(DESKTOP, true, &[], MemberRole::Owner, Changes::Any);
    activate(&mut h, "Archive room");
    activate(&mut h, "Archive");
    let reason = "There is a call in this room. Archive it when the call is over.";
    apply(&mut h, Update::RoomNotDescribed { room: ROOM.into(), what: Detail::Archived, reason: reason.into() });
    live(&h, reason);
    assert!(focused(&h, "Archive room") && !shown(&h, NOTE));
}

#[test]
fn it_is_offered_only_where_it_can_be_done() {
    for (offered, mine, changes) in [
        (false, MemberRole::Owner, Changes::Any),
        (true, MemberRole::Member, Changes::Any),
        (true, MemberRole::Owner, Changes::RemovalOnly),
        (true, MemberRole::Owner, Changes::Fixed),
    ] {
        let h = pane(DESKTOP, offered, &[], mine, changes);
        assert!(!shown(&h, "Archive room"), "{offered} {mine:?} {changes:?}");
        let h = pane(DESKTOP, offered, &[ROOM], mine, changes);
        assert!(!shown(&h, "Restore room"), "{offered} {mine:?} {changes:?}");
    }
}

#[test]
fn whoever_has_the_room_open_is_told_and_has_no_message_box_until_it_is_restored() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, true, &[]);
        if size == PHONE {
            activate(&mut h, "General chat");
        }
        h.get_by_role_and_label(Role::MultilineTextInput, "Message").focus();
        settle(&mut h);
        archived(&mut h, &["plans"]);
        assert!(!told(&h), "it is another room");
        archived(&mut h, &[ROOM]);
        assert_eq!(h.state().announcement(), Some("This room was archived. Nobody can write in it."));
        assert!(shown(&h, NOTE) && !shown(&h, "Message"));
        assert!(!shown(&h, "Continue this conversation"), "it goes on here, once it is restored");
        if size == DESKTOP {
            let list = h.get_by_label("Archive").rect().bottom();
            assert!(h.get_all_by_label("General chat").any(|row| row.rect().top() >= list), "it is listed under Archive");
            assert!(h.query_all_by_label("General chat").any(|row| row.is_focused()), "the focus is on the room in the list");
        }
        archived(&mut h, &[]);
        assert_eq!(h.state().announcement(), Some("This room was restored. You can write in it again."));
        assert!(!shown(&h, NOTE) && shown(&h, "Message"));
    }
}

#[test]
fn an_imported_archive_stays_one_and_is_continued_elsewhere() {
    let mut h = chat(DESKTOP, true, &[]);
    apply(&mut h, Update::Archive { room: ROOM.into(), times: Vec::new() });
    archived(&mut h, &["plans"]);
    archived(&mut h, &[]);
    assert!(shown(&h, "Archive: read only") && shown(&h, "Continue this conversation") && !shown(&h, NOTE));
}
