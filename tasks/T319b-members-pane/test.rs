//! T319b: the Members pane, on a wide window and a phone, from the keyboard (rules 1, 2 and 4 of the Craft
//! accessibility standard): it is found with the room's own controls, says who is in the room and what each change came
//! to, offers only what the person's role allows, asks before it takes someone out, and gives focus back.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, PhonePane, SearchResult, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberChange, MemberRole, Members};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_ui_model::Command;
use egui::Key;
use egui::accesskit::{Live, Toggled};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";
const ROOM: &str = "general";

use MemberRole::{Admin, Guest, Member, Owner};

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

/// Ana, signed in to a server that says who is in a room and lets people be found, in `general` and `plans`.
fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::CreateRoomsOffered(true));
    apply(&mut h, Update::MembersOffered(true));
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms: vec![ROOM.into(), "plans".into()] });
    h.state_mut().take_actions();
    h
}

/// Tab to the control named `label`.
#[track_caller]
fn tab_to(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..80 {
        if h.query_by_label(label).is_some_and(|node| node.is_focused()) {
            return;
        }
        h.key_press(Key::Tab);
        settle(h);
    }
    panic!("Tab did not reach {label:?}");
}

#[track_caller]
fn activate(h: &mut Harness<'_, Window>, label: &str) {
    tab_to(h, label);
    h.key_press(Key::Enter);
    settle(h);
}

fn esc(h: &mut Harness<'_, Window>) {
    h.key_press(Key::Escape);
    settle(h);
}

/// What the pane asked the worker for since the last look.
fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let commands =
        h.state_mut().take_actions().into_iter().filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None });
    commands.filter(|command| matches!(command, Command::ShowMembers { .. } | Command::ChangeMember { .. } | Command::FindPeople { .. })).collect()
}

fn show(room: Option<&str>) -> Command {
    Command::ShowMembers { room: room.map(str::to_owned) }
}

fn change(person: &str, change: MemberChange, seen: MemberRole) -> Command {
    Command::ChangeMember { room: ROOM.into(), person: person.into(), change, seen }
}

fn listed(mine: MemberRole, changes: Changes, people: &[(&str, MemberRole)]) -> Update {
    let people = people.iter().map(|(person, role)| ((*person).to_owned(), *role)).collect();
    Update::Members { room: ROOM.into(), members: Members { mine, changes, more: false, people } }
}

fn changed(person: &str, change: MemberChange) -> Update {
    Update::MemberChanged { room: ROOM.into(), person: person.into(), change }
}

/// The pane open on `general`, with this list.
fn pane(size: [f32; 2], mine: MemberRole, changes: Changes, people: &[(&str, MemberRole)]) -> Harness<'static, Window> {
    let mut h = chat(size);
    if size == PHONE {
        activate(&mut h, ROOM);
        activate(&mut h, "Options");
    }
    activate(&mut h, "Members");
    apply(&mut h, listed(mine, changes, people));
    h.state_mut().take_actions();
    h
}

#[track_caller]
fn live(h: &Harness<'_, Window>, text: &str) {
    assert_eq!(h.get_by_label(text).accesskit_node().live(), Live::Polite, "{text:?} is said");
}

fn shown(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_by_label(label).is_some()
}

#[test]
fn the_members_button_opens_the_pane_beside_the_conversation_and_esc_gives_focus_back() {
    let mut h = chat(DESKTOP);
    activate(&mut h, "Members");
    assert_eq!(asked(&mut h), [show(Some(ROOM))]);
    assert!(h.get_by_label("Close members").is_focused());
    assert_eq!(h.get_by_label("Members").accesskit_node().toggled(), Some(Toggled::True));
    live(&h, "Loading members...");

    apply(&mut h, listed(Member, Changes::Any, &[(ANA, Member), (BO, Owner)]));
    live(&h, "2 people.");
    assert!(shown(&h, "Members of general") && shown(&h, "ana@example.org (you), member") && shown(&h, "bo@example.org, owner"));
    assert!(h.get_by_label("Close members").is_focused(), "a list that came in moves nothing");
    assert!(shown(&h, "Message"), "the conversation is still there");

    esc(&mut h);
    assert!(!shown(&h, "Close members"));
    assert_eq!(asked(&mut h), [show(None)]);
    assert!(h.get_by_label("Members").is_focused());
}

#[test]
fn an_owner_gives_a_role_and_the_pane_says_what_became_of_it() {
    let mut h = pane(DESKTOP, Owner, Changes::Any, &[(ANA, Owner), (BO, Member)]);
    activate(&mut h, "Change bo@example.org");
    assert!(h.get_by_label("Make admin: bo@example.org").is_focused(), "the choices open with focus on the first");
    assert!(!shown(&h, "Make member: bo@example.org"), "the role he has is not offered");
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(asked(&mut h), [change(BO, MemberChange::MakeAdmin, Member)]);
    live(&h, "Changing the role of bo@example.org...");
    assert!(shown(&h, "bo@example.org, member"), "nothing changes until the server says so");
    assert!(h.get_by_label("Change bo@example.org").accesskit_node().is_disabled(), "one change at a time");

    apply(&mut h, changed(BO, MemberChange::MakeAdmin));
    apply(&mut h, listed(Owner, Changes::Any, &[(ANA, Owner), (BO, Admin)]));
    live(&h, "bo@example.org is now an admin.");
    assert!(shown(&h, "bo@example.org, admin"));
    assert!(h.get_by_label("Change bo@example.org").is_focused(), "focus is back on his row");
}

#[test]
fn a_new_owner_is_asked_first_and_the_answer_does_not_take_focus_from_elsewhere() {
    let mut h = pane(DESKTOP, Owner, Changes::Any, &[(ANA, Owner), (BO, Member)]);
    activate(&mut h, "Change bo@example.org");
    activate(&mut h, "Make owner: bo@example.org");
    live(&h, "Make bo@example.org an owner? They will be able to remove you.");
    assert!(h.get_by_label("Cancel").is_focused());
    assert_eq!(asked(&mut h), [], "nothing is sent by asking");
    activate(&mut h, "Make owner: bo@example.org");
    assert_eq!(asked(&mut h), [change(BO, MemberChange::MakeOwner, Member)]);

    // She moves on while the server answers: the answer leaves her where she is.
    tab_to(&mut h, "Close members");
    apply(&mut h, changed(BO, MemberChange::MakeOwner));
    apply(&mut h, listed(Owner, Changes::Any, &[(ANA, Owner), (BO, Owner)]));
    live(&h, "bo@example.org is now an owner.");
    assert!(h.get_by_label("Close members").is_focused());
}

#[test]
fn removing_someone_is_asked_first_and_esc_closes_one_thing_at_a_time() {
    let mut h = pane(DESKTOP, Owner, Changes::Any, &[(ANA, Owner), (BO, Member)]);
    activate(&mut h, "Change bo@example.org");
    activate(&mut h, "Remove from room: bo@example.org");
    live(&h, "Remove bo@example.org from general?");
    assert!(h.get_by_label("Keep").is_focused(), "the safe answer has focus");
    assert_eq!(asked(&mut h), [], "nothing is sent by asking");

    esc(&mut h);
    assert!(!shown(&h, "Keep"));
    assert!(h.get_by_label("Make admin: bo@example.org").is_focused(), "back in his choices");
    esc(&mut h);
    assert!(h.get_by_label("Change bo@example.org").is_focused());
    assert!(shown(&h, "Close members"), "the pane is still open");

    activate(&mut h, "Change bo@example.org");
    activate(&mut h, "Remove from room: bo@example.org");
    activate(&mut h, "Remove: bo@example.org");
    assert_eq!(asked(&mut h), [change(BO, MemberChange::Remove, Member)]);
    apply(&mut h, changed(BO, MemberChange::Remove));
    apply(&mut h, listed(Owner, Changes::Any, &[(ANA, Owner)]));
    live(&h, "Removed bo@example.org.");
    live(&h, "1 person.");
    assert!(!shown(&h, "bo@example.org, member"));
    assert!(h.get_by_label("Find people by email address").is_focused(), "his row is gone: focus is on a control that is there");
}

#[test]
fn people_are_found_and_added_one_at_a_time() {
    let mut h = pane(DESKTOP, Admin, Changes::Any, &[(ANA, Admin), (BO, Owner)]);
    tab_to(&mut h, "Find people by email address");
    assert!(!shown(&h, "Add cy@example.org"), "nobody is listed before something is typed");
    h.event(egui::Event::Text("o".into()));
    settle(&mut h);
    assert_eq!(asked(&mut h), [Command::FindPeople { query: "o".into() }]);
    apply(&mut h, Update::People { query: "o".into(), found: Some(FoundPeople { people: vec![BO.into(), CY.into()], more: false }) });
    live(&h, "2 people found.");
    assert!(shown(&h, "bo@example.org is already in this room."), "everyone counted is listed");

    // Enter in the search adds nobody.
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(asked(&mut h), []);
    assert!(h.get_by_label("Find people by email address").is_focused());

    activate(&mut h, "Add cy@example.org");
    assert_eq!(asked(&mut h), [change(CY, MemberChange::Add, Member)]);
    live(&h, "Adding cy@example.org...");
    apply(&mut h, changed(CY, MemberChange::Add));
    apply(&mut h, listed(Admin, Changes::Any, &[(ANA, Admin), (BO, Owner), (CY, Member)]));
    live(&h, "Added cy@example.org.");
    live(&h, "3 people.");
    assert!(shown(&h, "cy@example.org is already in this room.") && !shown(&h, "Add cy@example.org"));
    assert!(h.get_by_label("Find people by email address").is_focused(), "ready for the next person");
}

#[test]
fn leaving_is_asked_first_and_the_window_says_the_person_left() {
    let mut h = pane(DESKTOP, Member, Changes::Any, &[(ANA, Member), (BO, Owner)]);
    activate(&mut h, "Leave room");
    live(&h, "Leave general? You will no longer see its messages.");
    assert!(h.get_by_label("Stay").is_focused());
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(asked(&mut h), []);
    assert!(h.get_by_label("Leave room").is_focused(), "Stay puts focus back on Leave room");

    activate(&mut h, "Leave room");
    activate(&mut h, "Leave room");
    assert_eq!(asked(&mut h), [change(ANA, MemberChange::Remove, Member)]);
    apply(&mut h, changed(ANA, MemberChange::Remove));
    apply(&mut h, Update::RoomGone { room: ROOM.into() });
    assert_eq!(h.state().announcement(), Some("You left general."));
    assert!(!shown(&h, "Close members") && !shown(&h, ROOM));
}

#[test]
fn the_leave_question_stays_through_a_new_role_and_goes_when_leaving_is_not_possible() {
    let mut h = pane(DESKTOP, Member, Changes::Any, &[(ANA, Member), (BO, Owner)]);
    activate(&mut h, "Leave room");
    apply(&mut h, listed(Admin, Changes::Any, &[(ANA, Admin), (BO, Owner)]));
    assert!(h.get_by_label("Stay").is_focused(), "leaving is the same question for an admin");
    // The other owner made her one and left: she is the only owner now.
    apply(&mut h, listed(Owner, Changes::Any, &[(ANA, Owner)]));
    assert!(!shown(&h, "Stay") && !shown(&h, "Leave room"));
    assert!(shown(&h, "You are the only owner. Make someone else an owner before you leave, or hide the room."));
    assert!(h.get_by_label("Close members").is_focused(), "focus is on a control that is there");
}

#[test]
fn the_only_owner_is_told_why_they_cannot_leave_or_step_down() {
    let mut h = pane(DESKTOP, Owner, Changes::Any, &[(ANA, Owner), (BO, Admin)]);
    assert!(!shown(&h, "Leave room") && !shown(&h, "Change ana@example.org"));
    assert!(shown(&h, "You are the only owner. Make someone else an owner before you leave, or hide the room."));

    // With a second owner both are there, and stepping down is asked first.
    apply(&mut h, listed(Owner, Changes::Any, &[(ANA, Owner), (BO, Owner)]));
    assert!(shown(&h, "Leave room"));
    activate(&mut h, "Change ana@example.org");
    assert!(h.get_by_label("Become an admin").is_focused());
    h.key_press(Key::Enter);
    settle(&mut h);
    live(&h, "Stop being an owner? Only an owner can make you one again.");
    assert!(h.get_by_label("Cancel").is_focused());
    assert_eq!(asked(&mut h), []);
    activate(&mut h, "Become an admin");
    assert_eq!(asked(&mut h), [change(ANA, MemberChange::MakeAdmin, Owner)]);
}

#[test]
fn stepping_down_goes_away_when_the_other_owner_leaves() {
    let mut h = pane(DESKTOP, Owner, Changes::Any, &[(ANA, Owner), (BO, Owner)]);
    activate(&mut h, "Change ana@example.org");
    assert!(h.get_by_label("Become an admin").is_focused());
    apply(&mut h, listed(Owner, Changes::Any, &[(ANA, Owner)]));
    assert!(!shown(&h, "Become an admin") && !shown(&h, "Cancel"), "nothing is offered that the server would refuse");
    assert!(h.get_by_label("Close members").is_focused(), "focus is on a control that is there");
}

#[test]
fn an_admin_is_offered_only_what_an_admin_may_do() {
    let mut h = pane(DESKTOP, Admin, Changes::Any, &[(ANA, Admin), (BO, Owner), (CY, Member), (DEE, Guest)]);
    assert!(!shown(&h, "Change bo@example.org") && !shown(&h, "Change ana@example.org"), "not an owner, and not their own role");
    activate(&mut h, "Change cy@example.org");
    assert!(h.get_by_label("Remove from room: cy@example.org").is_focused(), "a member can only be removed");
    assert!(!shown(&h, "Make admin: cy@example.org") && !shown(&h, "Make owner: cy@example.org"));
    esc(&mut h);
    activate(&mut h, "Change dee@example.org");
    assert!(h.get_by_label("Make member: dee@example.org").is_focused());
    assert!(shown(&h, "Remove from room: dee@example.org") && !shown(&h, "Make admin: dee@example.org"));

    // A member changes nobody and adds nobody, but can leave.
    apply(&mut h, listed(Member, Changes::Any, &[(ANA, Member), (BO, Owner), (CY, Member), (DEE, Guest)]));
    assert!(!shown(&h, "Change cy@example.org") && !shown(&h, "Change dee@example.org") && !shown(&h, "Find people by email address"));
    assert!(shown(&h, "Leave room"));
    assert!(h.get_by_label("Close members").is_focused(), "the choices that went leave focus on a control that is there");
}

#[test]
fn a_room_whose_people_are_fixed_offers_no_change() {
    let h = pane(DESKTOP, Owner, Changes::Fixed, &[(ANA, Owner), (BO, Owner)]);
    assert!(shown(&h, "Who is in this conversation cannot be changed. You can hide it from your list."));
    assert!(!shown(&h, "Leave room") && !shown(&h, "Change bo@example.org") && !shown(&h, "Find people by email address"));

    // One that takes nobody new still lets people go, and gives no roles.
    let mut h = pane(DESKTOP, Owner, Changes::RemovalOnly, &[(ANA, Owner), (BO, Owner), (CY, Member)]);
    assert!(shown(&h, "Leave room") && !shown(&h, "Find people by email address") && !shown(&h, "Change ana@example.org"));
    activate(&mut h, "Change cy@example.org");
    assert!(h.get_by_label("Remove from room: cy@example.org").is_focused());
    assert!(!shown(&h, "Make admin: cy@example.org"));
}

#[test]
fn a_change_the_server_refused_is_said_where_the_person_is() {
    let mut h = pane(DESKTOP, Owner, Changes::Any, &[(ANA, Owner), (BO, Member)]);
    activate(&mut h, "Change bo@example.org");
    h.key_press(Key::Enter);
    settle(&mut h);
    let refusal =
        |reason: &str| Update::MemberNotChanged { room: ROOM.into(), person: BO.into(), change: MemberChange::MakeAdmin, reason: reason.into() };
    apply(&mut h, refusal("You cannot make that change in this room."));
    live(&h, "You cannot make that change in this room.");
    assert!(h.get_by_label("Change bo@example.org").is_focused(), "on the row it was about, enabled again");
    assert!(shown(&h, "bo@example.org, member"));

    // With the pane closed meanwhile it is a notice, not lost.
    activate(&mut h, "Change bo@example.org");
    h.key_press(Key::Enter);
    settle(&mut h);
    esc(&mut h);
    assert!(!shown(&h, "Close members"));
    apply(&mut h, refusal("Too many changes at once. Try again in a moment."));
    assert_eq!(h.state().notice(), Some("Too many changes at once. Try again in a moment."));
}

#[test]
fn a_list_that_could_not_be_read_says_why_and_can_be_asked_for_again() {
    let mut h = chat(DESKTOP);
    activate(&mut h, "Members");
    asked(&mut h);
    apply(&mut h, Update::MembersFailed { room: ROOM.into(), reason: "The connection to the server was lost.".into() });
    live(&h, "The connection to the server was lost.");
    activate(&mut h, "Try again");
    assert_eq!(asked(&mut h), [show(Some(ROOM))]);
    live(&h, "Loading members...");
}

#[test]
fn a_list_that_changes_under_open_choices_puts_them_away() {
    let mut h = pane(DESKTOP, Owner, Changes::Any, &[(ANA, Owner), (BO, Member), (CY, Member)]);
    activate(&mut h, "Change bo@example.org");
    // Someone else's change to another person leaves the choices open.
    apply(&mut h, listed(Owner, Changes::Any, &[(ANA, Owner), (BO, Member), (CY, Admin)]));
    assert!(h.get_by_label("Make admin: bo@example.org").is_focused());
    // His own role changing closes them: what they offered was for the role he had.
    apply(&mut h, listed(Owner, Changes::Any, &[(ANA, Owner), (BO, Admin), (CY, Admin)]));
    assert!(!shown(&h, "Make owner: bo@example.org"));
    assert!(h.get_by_label("Change bo@example.org").is_focused());
    // And when he is gone, focus is on a control that is there.
    activate(&mut h, "Change bo@example.org");
    apply(&mut h, listed(Owner, Changes::Any, &[(ANA, Owner), (CY, Admin)]));
    assert!(h.get_by_label("Close members").is_focused());
}

#[test]
fn another_room_or_a_room_that_went_closes_the_pane() {
    let mut h = pane(DESKTOP, Member, Changes::Any, &[(ANA, Member), (BO, Owner)]);
    activate(&mut h, "plans");
    assert!(!shown(&h, "Close members"), "it showed who is in the other room");
    assert_eq!(asked(&mut h), [show(None)]);
    assert_eq!(h.get_by_label("Members").accesskit_node().toggled(), Some(Toggled::False));

    activate(&mut h, "Members");
    assert_eq!(asked(&mut h), [show(Some("plans"))]);
    apply(&mut h, Update::RoomGone { room: "plans".into() });
    assert!(!shown(&h, "Close members"));
    assert_eq!(h.state().announcement(), Some("You are no longer in plans."), "they were taken out: they did not leave");

    // Put back in the room later, they do not find the pane open on the list from before.
    apply(&mut h, Update::RoomsAdded { rooms: vec!["plans".into()] });
    activate(&mut h, "plans");
    assert!(shown(&h, "Message") && !shown(&h, "Close members"));
}

#[test]
fn a_thread_and_the_pane_share_one_place() {
    let line = |cursor, author: &str, html: &str| Shown::Line(Line { cursor, author: author.to_owned(), html: html.to_owned(), edited: false });
    let mut h = chat(DESKTOP);
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![line(5, BO, "<p>the plan</p>"), line(6, ANA, "<p>first reply</p>")] });
    apply(&mut h, Update::Threads { room: ROOM.into(), parents: vec![(6, 5)] });
    h.get_by_label("1 reply").click();
    settle(&mut h);
    assert_eq!(h.state().open_thread(), Some((ROOM, 5)));

    activate(&mut h, "Members");
    assert_eq!(h.state().open_thread(), None, "closing the pane does not bring the thread back");
    assert!(shown(&h, "Close members") && !shown(&h, "Close thread"));
    asked(&mut h);
    h.get_by_label("1 reply").click();
    settle(&mut h);
    assert!(shown(&h, "Close thread") && !shown(&h, "Close members"));
    assert_eq!(asked(&mut h), [show(None)]);
}

#[test]
fn a_message_opened_from_a_search_is_not_left_behind_the_pane() {
    let line = |cursor, author: &str, html: &str| Shown::Line(Line { cursor, author: author.to_owned(), html: html.to_owned(), edited: false });
    let mut h = pane(DESKTOP, Member, Changes::Any, &[(ANA, Member), (BO, Owner)]);
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![line(5, BO, "<p>the plan</p>"), line(6, ANA, "<p>first reply</p>")] });
    apply(&mut h, Update::Threads { room: ROOM.into(), parents: vec![(6, 5)] });
    let found = SearchResult { room: ROOM.into(), cursor: 6, author: ANA.into(), snippet: "first reply".into() };
    apply(&mut h, Update::SearchResults { query: "reply".into(), results: vec![found] });
    asked(&mut h);
    h.get_by_label("ana@example.org in general: first reply").click();
    settle(&mut h);
    assert_eq!(h.state().open_thread(), Some((ROOM, 5)));
    assert!(shown(&h, "Close thread") && !shown(&h, "Close members"), "the reply's thread shows where the pane was");
    assert_eq!(asked(&mut h), [show(None)]);
}

#[test]
fn a_refusal_that_comes_while_the_phone_shows_the_room_list_is_a_notice() {
    let mut h = pane(PHONE, Owner, Changes::Any, &[(ANA, Owner), (BO, Member)]);
    activate(&mut h, "Change bo@example.org");
    activate(&mut h, "Remove from room: bo@example.org");
    activate(&mut h, "Remove: bo@example.org");
    activate(&mut h, "< Chats");
    assert_eq!(h.state().phone_pane(), PhonePane::Chats);
    let reason = "You cannot make that change in this room.";
    apply(&mut h, Update::MemberNotChanged { room: ROOM.into(), person: BO.into(), change: MemberChange::Remove, reason: reason.into() });
    assert_eq!(h.state().notice(), Some(reason), "the pane that would say it is not on screen");
}

#[test]
fn on_a_phone_the_pane_takes_the_place_of_the_conversation() {
    let mut h = pane(PHONE, Owner, Changes::Any, &[(ANA, Owner), (BO, Member)]);
    assert_eq!(h.state().phone_pane(), PhonePane::Conversation);
    assert!(shown(&h, "Members of general") && shown(&h, "bo@example.org, member"));
    assert!(!shown(&h, "Message"), "the composer is not under it");
    activate(&mut h, "Change bo@example.org");
    assert!(h.get_by_label("Make admin: bo@example.org").is_focused());

    esc(&mut h);
    assert!(h.get_by_label("Change bo@example.org").is_focused());
    esc(&mut h);
    assert!(!shown(&h, "Close members") && shown(&h, "Message"), "the conversation is back");
    assert!(h.get_by_label("Members").is_focused());
    assert_eq!(h.state().phone_pane(), PhonePane::Conversation);
}

#[test]
fn a_server_that_does_not_say_who_is_in_a_room_has_no_members_button() {
    let mut h = chat(DESKTOP);
    activate(&mut h, "Members");
    apply(&mut h, Update::MembersOffered(false));
    assert!(!shown(&h, "Members") && !shown(&h, "Close members"), "after a reconnection to a server without it");
}
