//! T558: the notes of a meeting in the window: written and saved by keyboard, put together with what somebody else saved
//! meanwhile, and never lost when the page is left.
use crewcraft_client_core::meeting_notes::Notes;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_ui_model::Command;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const ROOM: &str = "general";
/// Monday 2026-11-23 00:00 UTC, and Thursday of that week at 12:20 UTC.
const MONDAY: u64 = 1_795_392_000_000;
const NOW: u64 = 1_795_695_600_000;
const DAY: u64 = 24 * 60 * 60 * 1000;

fn window(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec![ROOM.to_owned()] });
    let details = [(ROOM.to_owned(), ("General".to_owned(), String::new()))].into();
    h.state_mut().apply(Update::RoomDetails { offered: true, details });
    h.run();
    h.state_mut().take_actions();
    h
}

fn listed(id: u64, version: u64, title: &str, state: MeetingState) -> Meeting {
    Meeting {
        id,
        room: ROOM.into(),
        version,
        owner: ME.into(),
        audience: Audience::Staff,
        start_ms: MONDAY + 3 * DAY + 15 * 60 * 60 * 1000,
        duration: 45,
        title: title.into(),
        agenda: String::new(),
        state,
    }
}

fn week(meetings: Vec<Meeting>) -> Update {
    Update::Meetings { from_ms: MONDAY, to_ms: MONDAY + 5 * DAY, now_ms: NOW, meetings, more: false }
}

/// Open the Calendar from the app bar and give it this week with `meetings`.
fn calendar(meetings: Vec<Meeting>) -> Harness<'static, Window> {
    let mut h = window([1100.0, 760.0]);
    h.state_mut().apply(Update::NotesOffered(true));
    h.get_by_label("Calendar").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::ListMeetings { weeks: 0 })]);
    h.state_mut().apply(week(meetings));
    h.run();
    h
}

const BO: &str = "bo@example.org";

fn notes(version: u64, by: &str, text: &str) -> Notes {
    Notes { version, by: by.into(), at_ms: MONDAY, text: text.into() }
}

fn told(h: &mut Harness<'static, Window>, notes: Notes) {
    h.state_mut().apply(Update::Notes { meeting: 7, answer: Ok(notes) });
    h.run();
}

fn saved(h: &mut Harness<'static, Window>, answer: Result<Notes, Option<String>>) {
    h.state_mut().apply(Update::NotesSaved { meeting: 7, answer });
    h.run();
}

fn save(version: u64, text: &str) -> Vec<Action> {
    vec![Action::Room(Command::SaveNotes { meeting: 7, version, text: text.into() })]
}

/// What the page has in its field.
fn field(h: &Harness<'static, Window>) -> String {
    h.get_by_role_and_label(Role::MultilineTextInput, "Notes").value().unwrap_or_default()
}

fn press(h: &mut Harness<'static, Window>, button: &str) {
    h.get_by_role_and_label(Role::Button, button).focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
}

/// Write `text` at the end.
fn write(h: &mut Harness<'static, Window>, text: &str) {
    let field = h.get_by_role_and_label(Role::MultilineTextInput, "Notes");
    field.focus();
    h.run();
    h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, Key::End);
    h.run();
    h.get_by_role_and_label(Role::MultilineTextInput, "Notes").type_text(text);
    h.run();
}

/// The page of the notes of Budget, read as `first`.
fn page(first: Notes) -> Harness<'static, Window> {
    let mut h = calendar(vec![listed(7, 1, "Budget", MeetingState::Scheduled), listed(8, 1, "Party", MeetingState::Cancelled)]);
    assert!(h.query_by_label("Notes of Party").is_none());
    press(&mut h, "Notes of Budget");
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::Notes { meeting: 7 })]);
    h.get_by_label("Reading the notes…");
    assert!(h.get_by_role_and_label(Role::Button, "Back to the calendar").is_focused());
    assert!(h.query_by_role(Role::MultilineTextInput).is_none(), "nothing is written before they were read");
    told(&mut h, first);
    h
}

#[test]
fn notes_are_written_saved_and_left() {
    let mut h = page(Notes::default());
    h.get_by_label("Nobody has written anything yet. Everybody in the room can.");
    write(&mut h, "Paint");
    h.get_by_label("Not saved yet.");
    h.key_press(Key::Tab);
    h.run();
    assert!(!h.get_by_role_and_label(Role::MultilineTextInput, "Notes").is_focused(), "Tab leaves the field");
    press(&mut h, "Save the notes");
    assert_eq!(h.state_mut().take_actions(), save(0, "Paint"));
    saved(&mut h, Ok(notes(1, ME, "Paint")));
    h.get_by_label_contains(&format!("Saved by {ME}, "));
    assert!(h.query_by_label("Not saved yet.").is_none());

    // Somebody else's change shows by itself, and what was not saved yet can be taken back.
    told(&mut h, notes(2, BO, "Paint: blue"));
    assert_eq!(field(&h), "Paint: blue");
    write(&mut h, "!");
    press(&mut h, "Discard my changes");
    assert_eq!((field(&h), h.state_mut().take_actions()), ("Paint: blue".to_owned(), vec![]));

    // Leaving saves, and the page is gone when that is done.
    write(&mut h, "!");
    h.get_by_role_and_label(Role::Button, "Save and go back");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(h.state_mut().take_actions(), save(2, "Paint: blue!"));
    h.get_by_label("Saving…");
    saved(&mut h, Ok(notes(3, ME, "Paint: blue!")));
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::CloseNotes)]);
    assert!(h.state().calendar_open() && h.get_by_role_and_label(Role::Button, "Notes of Budget").is_focused());
}

#[test]
fn what_two_people_wrote_at_once_is_put_together() {
    let mut h = page(notes(1, BO, "Paint\nDoors"));
    write(&mut h, "\nRoof");
    told(&mut h, notes(2, BO, "Paint: blue\nDoors"));
    h.get_by_label(&format!("{BO} changed them too. Saving puts both together."));
    assert_eq!(field(&h), "Paint\nDoors\nRoof", "not under the person's hands");
    press(&mut h, "Save the notes");
    assert_eq!(h.state_mut().take_actions(), save(2, "Paint: blue\nDoors\nRoof"));

    // Somebody was faster still: it is saved again with theirs, whichever of the two answers comes first.
    saved(&mut h, Err(None));
    assert_eq!(h.state_mut().take_actions(), vec![]);
    told(&mut h, notes(3, BO, "Paint: red\nDoors"));
    assert_eq!(h.state_mut().take_actions(), save(3, "Paint: red\nDoors\nRoof"));
    told(&mut h, notes(4, BO, "Paint: red\nDoors: two"));
    saved(&mut h, Err(None));
    assert_eq!(h.state_mut().take_actions(), save(4, "Paint: red\nDoors: two\nRoof"));
    saved(&mut h, Ok(notes(5, ME, "Paint: red\nDoors: two\nRoof")));

    // The same line: both are kept, and it is said.
    write(&mut h, "?");
    told(&mut h, notes(6, BO, "Paint: red\nDoors: two\nRoof!"));
    press(&mut h, "Save the notes");
    assert_eq!(h.state_mut().take_actions(), save(6, "Paint: red\nDoors: two\nRoof!\nRoof?"));
    saved(&mut h, Ok(notes(7, ME, "Paint: red\nDoors: two\nRoof!\nRoof?")));
    h.get_by_label_contains("changed the same lines, so both are in the notes now");
}

#[test]
fn notes_that_could_not_be_saved_stay_on_the_page() {
    let mut h = page(notes(1, BO, "Paint"));
    write(&mut h, "!");
    // Closing the calendar saves too.
    press(&mut h, "Close calendar");
    assert_eq!(h.state_mut().take_actions(), save(1, "Paint!"));
    saved(&mut h, Err(Some("There is no connection.".into())));
    h.get_by_label("The notes of Budget are not saved. There is no connection.");
    press(&mut h, "Calendar");
    h.state_mut().take_actions();
    h.get_by_label("There is no connection.");
    assert_eq!(field(&h), "Paint!");
    press(&mut h, "Save the notes");
    assert_eq!(h.state_mut().take_actions(), save(1, "Paint!"));
    saved(&mut h, Ok(notes(2, ME, "Paint!")));

    // In an archived room they are read. Words from before that do not keep the person on the page.
    write(&mut h, "!");
    h.state_mut().apply(Update::ArchivedRooms { offered: true, rooms: [ROOM.to_owned()].into() });
    h.run();
    h.get_by_label("Paint!!");
    assert!(h.query_by_role(Role::MultilineTextInput).is_none() && h.query_by_label("Save the notes").is_none());
    press(&mut h, "Save and go back");
    assert_eq!(h.state_mut().take_actions(), save(2, "Paint!!"));
    saved(&mut h, Err(Some("You cannot change these notes.".into())));
    press(&mut h, "Discard my changes");
    press(&mut h, "Back to the calendar");
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::CloseNotes)]);
}

#[test]
fn a_page_that_cannot_be_read_can_be_tried_again() {
    let mut h = calendar(vec![listed(7, 1, "Budget", MeetingState::Held)]);
    press(&mut h, "Notes of Budget");
    h.state_mut().take_actions();
    h.state_mut().apply(Update::Notes { meeting: 7, answer: Err("There is no connection.".into()) });
    h.run();
    h.get_by_label("There is no connection.");
    press(&mut h, "Try again");
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::Notes { meeting: 7 })]);
    // A late answer about another meeting is not shown.
    h.state_mut().apply(Update::Notes { meeting: 8, answer: Ok(notes(1, BO, "Party")) });
    h.run();
    assert!(h.query_by_role(Role::MultilineTextInput).is_none());
    press(&mut h, "Back to the calendar");
    h.state_mut().apply(Update::NotesOffered(false));
    h.run();
    assert!(h.query_by_label("Notes of Budget").is_none(), "a server without them");
}
