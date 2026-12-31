//! Who is in a room, in the window (T319b, REQUIREMENTS 2.2 "Group rooms"): the Members button and its pane.
//!
//! Owns: the pane's state (`MembersPane`), its drawing and its updates. Called by `lib.rs`, which draws the Members
//! button with the room's other controls, puts the pane where a thread goes (beside the conversation in a wide
//! window, in its place on a phone) and passes on the worker's answers. The pane changes nothing itself: it hands
//! `Command::ShowMembers` and `Command::ChangeMember` to the worker, and shows a change only once the server's list
//! has it.
//!
//! In a room where only admins may post, a member's row offers to let them post too (T540). That is a change of what the
//! person may do there, not of who is in the room, so a channel with the people of its team offers it as well.
//!
//! What a row offers follows the server's rules (`crewcraft_server_core::members`), so that a button is not there
//! only to be refused; the server still decides. Finding people to add (`PeopleSearch`) is shared with the New room
//! and Direct message forms.
//!
//! Keyboard focus: opening the pane puts it on Close members, a person's choices open with it on the first, a
//! question on its safe answer, and each of them closes with it back on the control that opened it. While a change
//! waits for the server its buttons are disabled and hold no focus; the answer puts focus back only when nothing
//! else has taken it meanwhile.

use std::sync::Arc;

use crewcraft_proto::members::{Changes, MemberChange, MemberRole, Members};
use crewcraft_proto::teams::ChannelKind;
use crewcraft_ui_model::Command;
use egui::{Button, Id, Key, Response, RichText, ScrollArea, Ui};

use crate::new_room::{PeopleSearch, part};
use crate::pictures::IN_LIST;
use crate::teams::general;
use crate::{Action, MAX_SEARCH_BYTES, Window, live_label};

/// The Members pane.
#[derive(Default)]
pub(crate) struct MembersPane {
    /// The server says and changes who is in a room.
    pub(crate) offered: bool,
    /// The room the pane shows.
    room: Option<String>,
    /// Who is in it, as the server last said.
    list: Option<Arc<Members>>,
    /// Who can post though only admins may (T540); none when the server does not say.
    posters: Option<Vec<String>>,
    /// Why that could not be read.
    failed: Option<String>,
    /// Finding people to add.
    pub(crate) people: PeopleSearch,
    /// The person whose choices show under their row.
    choosing: Option<String>,
    /// The change the pane asks about before it sends it, and for whom.
    asking: Option<(String, MemberChange)>,
    /// The change that was sent and is not answered.
    changing: Option<(String, MemberChange)>,
    /// What the last change came to, and whether it was refused.
    said: Option<(String, bool)>,
    focus_to: Option<Return>,
    /// The person whose row had keyboard focus when the pane was last drawn: their Change button, choices or question.
    focus_row: Option<String>,
    /// Leave room, or an answer to its question, had keyboard focus when the pane was last drawn.
    focus_leave: bool,
    /// Nothing had keyboard focus when the pane was last drawn.
    focus_free: bool,
    /// The pane was drawn when the window last was: it is what the person is looking at, not behind a form, another
    /// area or, on a phone, the room list.
    pub(crate) drawn: bool,
    /// The room the person just left with Leave room, until it goes.
    left: Option<String>,
}

/// A control that keyboard focus moves to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Return {
    /// The Members button, which opens the pane.
    Open,
    Close,
    Find,
    /// A person's Change button.
    Change(String),
    /// The first of a person's choices.
    Choice,
    /// The safe answer of a question.
    Safe,
    Leave,
}

/// What the person answered a question.
enum Answer {
    Waiting,
    Safe,
    /// With the button that was pressed.
    Go(Id),
}

impl MembersPane {
    /// The keyboard goes to the pane (T594).
    pub(crate) fn focus(&mut self) {
        self.focus_to = Some(Return::Close);
    }

    /// Whether the pane is open on `room`.
    pub(crate) fn shows(&self, room: &str) -> bool {
        self.room.as_deref() == Some(room)
    }

    /// A closed pane, on the same connection.
    fn cleared(&mut self) -> Self {
        Self { offered: self.offered, people: std::mem::take(&mut self.people).cleared(), left: self.left.take(), ..Self::default() }
    }

    /// `room` is gone: a pane that shows it is put away. Whether the person left it themselves just now.
    pub(crate) fn gone(&mut self, room: &str) -> bool {
        if self.shows(room) {
            *self = self.cleared();
        }
        self.left.take_if(|left| left == room).is_some()
    }

    /// The line under the heading: how many people, or why they could not be read.
    fn describe(&self) -> String {
        match (&self.failed, &self.list) {
            (Some(reason), _) => reason.clone(),
            (None, None) => "Loading members...".to_owned(),
            (None, Some(list)) => match (list.people.len(), list.more) {
                (count, true) => format!("The first {count} people."),
                (1, false) => "1 person.".to_owned(),
                (count, false) => format!("{count} people."),
            },
        }
    }
}

fn role_in(list: &Members, person: &str) -> Option<MemberRole> {
    list.people.iter().find(|(address, _)| address == person).map(|(_, role)| *role)
}

pub(crate) fn role_word(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Guest => "guest",
        MemberRole::Member => "member",
        MemberRole::Admin => "admin",
        MemberRole::Owner => "owner",
    }
}

pub(crate) fn role_given(change: MemberChange) -> Option<MemberRole> {
    match change {
        MemberChange::MakeMember => Some(MemberRole::Member),
        MemberChange::MakeAdmin => Some(MemberRole::Admin),
        MemberChange::MakeOwner => Some(MemberRole::Owner),
        MemberChange::Add | MemberChange::Remove | MemberChange::AllowPosts | MemberChange::StopPosts => None,
    }
}

/// Whether the person is the room's only owner, as far as the list shows.
fn only_owner(list: &Members) -> bool {
    list.mine == MemberRole::Owner && !list.more && list.people.iter().filter(|(_, role)| *role == MemberRole::Owner).count() < 2
}

/// What the person may do to someone with `role` (`own`: to themselves, other than leaving), by the server's rules: an
/// owner gives any role and removes anyone, and steps down once someone else is an owner; an admin only acts on those
/// below an admin. Both let a member post where only admins may, or no longer: `posts` says whether the person is let,
/// and is none where nobody needs to be (T540). A service with any role is let post,
/// or only suggest messages (T555), and is not offered to be made an admin or owner: nobody could ask it for anything, and
/// the last owner could leave the room to it.
fn choices(list: &Members, (person, role): (&str, MemberRole), own: bool, posts: Option<bool>) -> Vec<MemberChange> {
    let roles = list.changes == Changes::Any;
    let removes = list.changes != Changes::Fixed;
    let mut offered = Vec::new();
    if let Some(let_post) = posts.filter(|_| list.mine >= MemberRole::Admin && (role == MemberRole::Member || is_service(person))) {
        offered.push(if let_post { MemberChange::StopPosts } else { MemberChange::AllowPosts });
    }
    match (list.mine, own) {
        (MemberRole::Owner, false) => {
            if roles {
                offered.extend(
                    [MemberChange::MakeMember, MemberChange::MakeAdmin, MemberChange::MakeOwner]
                        .into_iter()
                        .filter(|change| role_given(*change) != Some(role) && (*change == MemberChange::MakeMember || !is_service(person))),
                );
            }
            if removes {
                offered.push(MemberChange::Remove);
            }
        }
        (MemberRole::Owner, true) if roles && !only_owner(list) => offered.extend([MemberChange::MakeAdmin, MemberChange::MakeMember]),
        (MemberRole::Admin, false) if role < MemberRole::Admin => {
            if roles && role == MemberRole::Guest {
                offered.push(MemberChange::MakeMember);
            }
            if removes {
                offered.push(MemberChange::Remove);
            }
        }
        _ => {}
    }
    offered
}

fn is_service(address: &str) -> bool {
    crewcraft_proto::service::name_of(address).is_some()
}

/// Whether the person has a Change button in `list`.
fn offers(list: &Members, person: &str, me: &str, posts: Option<bool>) -> bool {
    role_in(list, person).is_some_and(|role| !choices(list, (person, role), person == me, posts).is_empty())
}

/// Of whom a room says whether they may post.
#[derive(Clone, Copy)]
struct Says {
    /// Of its members: only admins may.
    members: bool,
    /// Of its services (T555): it is no conversation of the people in it, such as a direct message with one.
    services: bool,
}

/// Whether `person` is let post though only admins may, or for a service whether it posts and does not only suggest
/// messages; none in a room that does not say it, or when the server does not.
fn let_post(posters: Option<&Vec<String>>, says: Says, person: &str) -> Option<bool> {
    posters.filter(|_| if is_service(person) { says.services } else { says.members }).map(|posters| posters.iter().any(|poster| poster == person))
}

/// What a change to `person` is called on its button.
fn choice_text(person: &str, change: MemberChange, own: bool) -> &'static str {
    match (change, own) {
        (MemberChange::AllowPosts, _) if is_service(person) => "Let it post",
        (MemberChange::StopPosts, _) if is_service(person) => "Let it only suggest messages",
        (MemberChange::Add, _) => "Add",
        (MemberChange::Remove, true) => "Leave room",
        (MemberChange::Remove, false) => "Remove from room",
        (MemberChange::AllowPosts, _) => "Allow to post",
        (MemberChange::StopPosts, _) => "Stop allowing to post",
        (MemberChange::MakeMember, true) => "Become a member",
        (MemberChange::MakeAdmin, true) => "Become an admin",
        (MemberChange::MakeOwner, true) => "Become an owner",
        (MemberChange::MakeMember, false) => "Make member",
        (MemberChange::MakeAdmin, false) => "Make admin",
        (MemberChange::MakeOwner, false) => "Make owner",
    }
}

/// Whether the pane asks before it sends the change: what takes someone out, and what the person cannot undo
/// themselves.
pub(crate) fn asks_first(change: MemberChange, own: bool) -> bool {
    own || matches!(change, MemberChange::Remove | MemberChange::MakeOwner)
}

/// The question about a change, its safe answer and the answer that makes it.
fn question(room: &str, person: &str, change: MemberChange, own: bool) -> (String, &'static str, &'static str) {
    match (change, own) {
        (MemberChange::Remove, true) => (format!("Leave {room}? You will no longer see its messages."), "Stay", "Leave room"),
        (MemberChange::Remove, false) => (format!("Remove {person} from {room}?"), "Keep", "Remove"),
        (MemberChange::MakeOwner, false) => (format!("Make {person} an owner? They will be able to remove you."), "Cancel", "Make owner"),
        (_, true) => ("Stop being an owner? Only an owner can make you one again.".to_owned(), "Cancel", choice_text(person, change, true)),
        (_, false) => (format!("{} for {person}?", choice_text(person, change, false)), "Cancel", choice_text(person, change, false)),
    }
}

/// What the status line says while a change waits for the server.
fn doing(person: &str, change: MemberChange, own: bool) -> String {
    match change {
        MemberChange::Add => format!("Adding {person}..."),
        MemberChange::Remove if own => "Leaving...".to_owned(),
        MemberChange::Remove => format!("Removing {person}..."),
        MemberChange::AllowPosts => format!("Allowing {person} to post..."),
        MemberChange::StopPosts => format!("Stopping {person} from posting..."),
        MemberChange::MakeMember | MemberChange::MakeAdmin | MemberChange::MakeOwner => {
            if own {
                "Changing your role...".to_owned()
            } else {
                format!("Changing the role of {person}...")
            }
        }
    }
}

/// What it says once the change is made.
pub(crate) fn done(person: &str, change: MemberChange, own: bool) -> String {
    let role = match change {
        MemberChange::Add => return format!("Added {person}."),
        MemberChange::Remove => return format!("Removed {person}."),
        MemberChange::AllowPosts => return format!("{person} is allowed to post now."),
        MemberChange::StopPosts if is_service(person) => return format!("{person} only suggests messages here now."),
        MemberChange::StopPosts => return format!("{person} is no longer allowed to post."),
        MemberChange::MakeMember => "a member",
        MemberChange::MakeAdmin => "an admin",
        MemberChange::MakeOwner => "an owner",
    };
    if own { format!("You are now {role}.") } else { format!("{person} is now {role}.") }
}

/// `posts` as `let_post` says it.
fn row_text(address: &str, role: MemberRole, own: bool, posts: Option<bool>) -> String {
    let role = role_word(role);
    let posts = match posts {
        Some(false) if is_service(address) => ", only suggests messages",
        Some(true) if !is_service(address) => ", allowed to post",
        _ => "",
    };
    if own { format!("{address} (you), {role}{posts}") } else { format!("{address}, {role}{posts}") }
}

/// Focus `response` if it is the control `focus_to` names, once.
fn take_focus(focus_to: &mut Option<Return>, control: &Return, response: &Response) {
    if focus_to.as_ref() == Some(control) {
        response.request_focus();
        *focus_to = None;
    }
}

/// Draw a question with its two answers, the safe one first. `named` ends the accessible name of the answer that makes
/// the change, so a screen reader's list of buttons says whom it is about.
fn ask_ui(
    ui: &mut Ui,
    (text, safe, go): (&str, &str, &str),
    named: Option<&str>,
    busy: bool,
    focus_to: &mut Option<Return>,
    focused: &mut bool,
) -> Answer {
    live_label(ui, "crewcraft-members-question", RichText::new(text));
    let mut answer = Answer::Waiting;
    ui.horizontal_wrapped(|ui| {
        let keep = ui.button(safe);
        take_focus(focus_to, &Return::Safe, &keep);
        let make = ui.add_enabled(!busy, Button::new(go));
        if let Some(person) = named {
            ui.ctx().accesskit_node_builder(make.id, |node| node.set_label(format!("{go}: {person}")));
        }
        *focused |= keep.has_focus() || make.has_focus();
        if keep.clicked() {
            answer = Answer::Safe;
        } else if make.clicked() {
            answer = Answer::Go(make.id);
        }
    });
    answer
}

impl Window {
    /// The Members button, with the room's own controls, when the server says who is in a room. It opens the pane and
    /// closes it.
    pub(crate) fn members_button(&mut self, ui: &mut Ui, room: &str) {
        if !self.members.offered {
            return;
        }
        let open = self.members.shows(room);
        let button = ui.add(Button::selectable(open, "Members").frame_when_inactive(true));
        take_focus(&mut self.members.focus_to, &Return::Open, &button);
        if button.clicked() {
            self.toggle_members(room);
        }
    }

    pub(crate) fn toggle_members(&mut self, room: &str) {
        if self.members.shows(room) { self.close_members() } else { self.open_members(room) }
    }

    fn open_members(&mut self, room: &str) {
        // A thread and who is in the room share one place.
        self.open_thread = None;
        self.thread_opener = None;
        let pane = self.members.cleared();
        self.members = MembersPane { room: Some(room.to_owned()), focus_to: Some(Return::Close), ..pane };
        self.actions.push(Action::Room(Command::ShowMembers { room: Some(room.to_owned()) }));
    }

    /// Close the pane, with focus back on the Members button.
    fn close_members(&mut self) {
        if self.put_members_away() {
            self.members.focus_to = Some(Return::Open);
        }
    }

    /// Close the pane without moving focus; whether it was open. A change already sent is still made.
    pub(crate) fn put_members_away(&mut self) -> bool {
        let open = self.members.room.is_some();
        self.members = self.members.cleared();
        if open {
            self.actions.push(Action::Room(Command::ShowMembers { room: None }));
        }
        open
    }

    /// Whether the pane is what the person is looking at.
    fn members_show(&self) -> bool {
        self.members.drawn
    }

    /// Whether the pane lets the person add people to a room with these `members`.
    fn adds_to(&self, members: &Members) -> bool {
        self.new_room.offered && members.mine >= MemberRole::Admin && members.changes == Changes::Any
    }

    pub(crate) fn members_offered(&mut self, offered: bool) {
        self.members.offered = offered;
        if !offered {
            self.put_members_away();
        }
    }

    /// The server said who is in `room`. Choices and a question about someone who is gone, or whose role or the
    /// person's own is another now, are put away; focus that was on a control that is gone goes to one that is there.
    pub(crate) fn members_listed(&mut self, room: &str, members: Members) {
        if !self.members.shows(room) {
            return;
        }
        let show = self.members_show();
        let adds = self.adds_to(&members);
        let says = self.says_who_posts(room, members.changes);
        let me = &self.email;
        let pane = &mut self.members;
        let posters = pane.posters.as_ref();
        let offers = |members: &Members, person: &str| offers(members, person, me, let_post(posters, says, person));
        let before = pane.list.take();
        let stale = |person: &str| before.as_deref().is_none_or(|old| old.mine != members.mine || role_in(old, person) != role_in(&members, person));
        let mut closed = None;
        // Leaving is the same question whatever role the person has by now.
        if let Some((person, _)) = pane.asking.take_if(|(person, change)| !(person == me && *change == MemberChange::Remove) && stale(person)) {
            closed = Some(person);
        }
        if let Some(person) = pane.choosing.take_if(|person| stale(person)) {
            closed = Some(person);
        }
        let was_on = pane.focus_row.take().filter(|_| show);
        let on_leave = std::mem::take(&mut pane.focus_leave) && show;
        let no_leave = members.changes == Changes::Fixed || only_owner(&members);
        if no_leave {
            // The only owner neither leaves nor steps down, whatever was open for it; nobody leaves a fixed room.
            let own = pane.asking.take_if(|(person, change)| person == me && (*change == MemberChange::Remove || only_owner(&members))).is_some();
            if own | pane.choosing.take_if(|person| *person == *me && only_owner(&members)).is_some() {
                closed = Some(me.clone());
            }
        }
        pane.focus_to = match pane.focus_to.take() {
            Some(Return::Change(person)) if !offers(&members, &person) => Some(Return::Close),
            Some(Return::Find) if !adds => Some(Return::Close),
            Some(Return::Leave) if no_leave => Some(Return::Close),
            Some(to) => Some(to),
            None if on_leave && no_leave => Some(Return::Close),
            None => match was_on {
                Some(person) if !offers(&members, &person) => Some(Return::Close),
                Some(person) if closed.as_ref() == Some(&person) => Some(Return::Change(person)),
                _ => None,
            },
        };
        pane.list = Some(Arc::new(members));
        pane.failed = None;
    }

    fn says_who_posts(&self, room: &str, changes: Changes) -> Says {
        Says { members: self.details.ruled(room), services: changes == Changes::Any || self.teams.kind(room).is_some() }
    }

    /// What the person may do now to `person`, one of those listed.
    fn offered_to(&self, person: &str) -> Vec<MemberChange> {
        let Some((list, room)) = self.members.list.as_deref().zip(self.members.room.as_deref()) else { return Vec::new() };
        let posts = let_post(self.members.posters.as_ref(), self.says_who_posts(room, list.changes), person);
        role_in(list, person).map_or_else(Vec::new, |role| choices(list, (person, role), person == self.email, posts))
    }

    /// Make a `change` to what rows of the open pane offer (T540). Choices that are not the same any more are put away, so that
    /// nobody presses what a button said before; focus that was in a row goes to a control that is still there.
    pub(crate) fn members_offer(&mut self, change: impl FnOnce(&mut Self)) {
        let choosing = self.members.choosing.clone();
        let offered = |window: &Self| choosing.as_deref().map(|person| window.offered_to(person));
        let before = offered(self);
        change(self);
        let closed = offered(self) != before;
        if closed {
            self.members.asking.take_if(|(person, _)| Some(&*person) == choosing.as_ref());
            self.members.choosing = None;
        }
        let Some(row) = self.members.focus_row.clone().filter(|_| self.members.drawn) else { return };
        if self.offered_to(&row).is_empty() {
            self.members.focus_to = Some(Return::Close);
        } else if closed && choosing.as_ref() == Some(&row) {
            self.members.focus_to = Some(Return::Change(row));
        }
    }

    /// Who can post in `room` though only admins may (T540).
    pub(crate) fn posters_listed(&mut self, room: &str, people: Vec<String>) {
        if self.members.shows(room) {
            self.details.lets_post = true;
            self.members_offer(|window| window.members.posters = Some(people));
        }
    }

    pub(crate) fn members_failed(&mut self, room: &str, reason: String) {
        if self.members.shows(room) {
            self.members.failed = Some(reason);
        }
    }

    /// The change the person asked for was made. The list that follows shows it.
    pub(crate) fn member_changed(&mut self, room: &str, person: &str, change: MemberChange) {
        let own = person == self.email;
        if own && change == MemberChange::Remove {
            // `RoomGone` follows, and says it as leaving.
            self.members.left = Some(room.to_owned());
            return;
        }
        let show = self.members_show();
        let adds = self.members.list.as_deref().is_some_and(|list| self.adds_to(list));
        let pane = &mut self.members;
        if !pane.shows(room) || pane.changing.as_ref().is_none_or(|(of, what)| of != person || *what != change) {
            return;
        }
        pane.changing = None;
        pane.said = Some((done(person, change, own), false));
        if show && pane.focus_free {
            match change {
                // Focus stayed in the search, for the next person.
                MemberChange::Add => {}
                // Their row goes with the next list.
                MemberChange::Remove => pane.focus_to = Some(if adds { Return::Find } else { Return::Close }),
                MemberChange::MakeMember | MemberChange::MakeAdmin | MemberChange::MakeOwner | MemberChange::AllowPosts | MemberChange::StopPosts => {
                    pane.focus_to = Some(Return::Change(person.to_owned()))
                }
            }
        }
    }

    /// The change was not made, or the app cannot tell. The reason stays in the pane, or is a notice when the pane is
    /// not what the person is looking at.
    pub(crate) fn member_not_changed(&mut self, room: &str, person: &str, change: MemberChange, reason: String) {
        let own = person == self.email;
        let show = self.members_show();
        let pane = &mut self.members;
        if !pane.shows(room) || pane.changing.as_ref().is_none_or(|(of, what)| of != person || *what != change) {
            self.notice = Some(reason);
            return;
        }
        pane.changing = None;
        pane.said = Some((reason.clone(), true));
        if !show {
            self.notice = Some(reason);
        } else if pane.focus_free {
            pane.focus_to = Some(match change {
                MemberChange::Add => Return::Find,
                MemberChange::Remove if own => Return::Leave,
                _ => Return::Change(person.to_owned()),
            });
        }
    }

    /// Esc in the pane closes the innermost thing open: a question, then a person's choices, then the pane.
    pub(crate) fn members_escape(&mut self) {
        let me = &self.email;
        let pane = &mut self.members;
        if self.details.unask(pane.room.as_deref()) || self.sharing.unask(pane.room.as_deref()) {
            return;
        }
        if let Some((person, change)) = pane.asking.take() {
            pane.focus_to = Some(if pane.choosing.is_some() {
                Return::Choice
            } else if person == *me && change == MemberChange::Remove {
                Return::Leave
            } else {
                Return::Change(person)
            });
        } else if let Some(person) = pane.choosing.take() {
            pane.focus_to = Some(Return::Change(person));
        } else {
            self.close_members();
        }
    }

    pub(crate) fn members_ui(&mut self, ui: &mut Ui, room: &str) {
        let kind = self.teams.kind(room);
        let team = self.teams.of(room).cloned();
        // The people of General are the team's.
        let general_of = team.as_ref().filter(|_| kind == Some(ChannelKind::General));
        let label = general_of.map_or_else(|| self.label(room), |team| team.name.clone());
        let leaves = match kind {
            Some(ChannelKind::General) => "Leave team",
            Some(ChannelKind::Private) => "Leave channel",
            Some(ChannelKind::Whole) | None => "Leave room",
        };
        let mut open_team = false;
        self.members.drawn = true;
        let me = self.email.clone();
        let archive = self.archived.contains(room);
        let adds = self.members.list.as_deref().is_some_and(|list| self.adds_to(list));
        let shown = |person: &str| self.status.of(person, &me).cloned();
        let shown: Vec<_> = self.members.list.iter().flat_map(|list| &list.people).map(|(person, _)| shown(person)).collect();
        let now = self.clock.map_or(0, |clock| (clock.now_ms)());
        let away = |person: &str| self.status.absence_of(person, &me, now).map(|absence| crate::away_words(self.clock, absence));
        let away: Vec<_> = self.members.list.iter().flat_map(|list| &list.people).map(|(person, _)| away(person)).collect();
        let works = |person: &str| self.working.of(person, &me).map(|hours| crate::hours_words(self.clock, hours));
        let works: Vec<_> = self.members.list.iter().flat_map(|list| &list.people).map(|(person, _)| works(person)).collect();
        let status = &self.status;
        let cards = self.directory.offered;
        let faces = self.faces.clone();
        let mut card = None;
        let (looked_into, service_looks) = (self.look_into.offered, self.look_into.service_looks);
        let says = self.says_who_posts(room, self.members.list.as_deref().map_or(Changes::Fixed, |list| list.changes));
        let details = &mut self.details;
        let (teams, sharing) = (&self.teams.list, &mut self.sharing);
        let pane = &mut self.members;
        let busy = pane.changing.is_some();
        let warn = ui.visuals().warn_fg_color;
        let mut commands = Vec::new();
        let mut close = false;
        let mut again = false;
        // The change to send, and the button that was pressed for it.
        let mut act: Option<(String, MemberChange, Id)> = None;
        let mut focus_row = None;
        let mut focus_leave = false;
        ScrollArea::vertical().id_salt(("members", room)).auto_shrink(false).show(ui, |ui| {
            ui.heading(format!("Members of {label}"));
            let button = ui.button("Close members");
            take_focus(&mut pane.focus_to, &Return::Close, &button);
            close = button.clicked();
            let count = RichText::new(pane.describe());
            live_label(ui, "crewcraft-members-count", if pane.failed.is_some() { count.color(warn) } else { count });
            if pane.failed.is_some() {
                part(ui, ("members-again", ""), |ui| again = ui.button("Try again").clicked());
            }
            match (&pane.changing, &pane.said) {
                (Some((person, change)), _) => live_label(ui, "crewcraft-members-said", RichText::new(doing(person, *change, *person == me))),
                (None, Some((said, true))) => live_label(ui, "crewcraft-members-said", RichText::new(said).color(warn)),
                (None, Some((said, false))) => live_label(ui, "crewcraft-members-said", RichText::new(said)),
                (None, None) => {}
            }
            let Some(list) = pane.list.clone() else { return };
            if let Some(team) = general_of {
                ui.label(format!("Everyone here is in every channel of {}, but for the private ones.", team.name));
            } else if let Some(team) = team.as_ref().filter(|_| kind == Some(ChannelKind::Private)) {
                ui.label(format!("This channel is private: only the people here see it. Whoever is added must be in {} already.", team.name));
            } else if let Some(team) = &team {
                ui.label(match sharing.names(room) {
                    Some(names) => format!("This channel is shared: everyone in {names} is in it. People are added and removed for a whole team."),
                    None => format!("Everyone in {} is in this channel. People are added and removed for the whole team.", team.name),
                });
                open_team = ui.button(format!("Show the members of {}", team.name)).clicked();
            }
            // An admin or an owner gives the room another name or topic here (T319c): a direct message, someone's
            // notes and an archive are named for their people.
            if details.offered && list.mine >= MemberRole::Admin && (list.changes != Changes::Fixed || kind.is_some()) {
                let archives = list.changes == Changes::Any || kind.is_some();
                part(ui, ("members-details", ""), |ui| details.fields_ui(ui, room, archives.then_some(&*label), &mut commands));
            }
            if kind == Some(ChannelKind::Whole) {
                part(ui, ("members-share", ""), |ui| {
                    sharing.share_ui(ui, (room, &label), list.mine >= MemberRole::Admin, archive, teams, &mut commands)
                });
            }
            if adds {
                ui.add_space(8.0);
                let find_label = ui.label("Find people by email address");
                let find = ui
                    .add(crate::one_line(&mut pane.people.text).char_limit(MAX_SEARCH_BYTES).desired_width(f32::INFINITY))
                    .labelled_by(find_label.id);
                take_focus(&mut pane.focus_to, &Return::Find, &find);
                // Enter stays here: nobody is added by a search, only by their own button.
                if find.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
                    find.request_focus();
                }
                if !pane.people.text.trim().is_empty() {
                    if let Some(command) = pane.people.ask() {
                        commands.push(command);
                    }
                    live_label(ui, "crewcraft-members-found", RichText::new(pane.people.describe()));
                    for person in pane.people.found() {
                        part(ui, ("members-found", &person), |ui| {
                            // Everyone found is listed, so what is counted aloud is what is there.
                            if role_in(&list, &person).is_some() {
                                ui.label(format!("{person} is already in this room."));
                            } else {
                                let add = ui.add_enabled(!busy, Button::new(format!("Add {person}")));
                                if add.clicked() {
                                    act = Some((person.clone(), MemberChange::Add, add.id));
                                }
                            }
                        });
                    }
                }
            }
            ui.add_space(8.0);
            for (index, (address, role)) in list.people.iter().enumerate() {
                let shown = shown.get(index).cloned().flatten();
                let own = *address == me;
                let posts = let_post(pane.posters.as_ref(), says, address);
                let offered = choices(&list, (address, *role), own, posts);
                part(ui, ("members-row", address), |ui| {
                    let mut focused = false;
                    ui.horizontal_wrapped(|ui| {
                        faces.draw(ui, address, address, IN_LIST);
                        let mut text = row_text(address, *role, own, posts);
                        if let Some(shown) = &shown {
                            status.mark(ui, shown.state, ui.text_style_height(&egui::TextStyle::Body));
                            text = format!("{text}. {}", crate::shown_words(shown));
                        }
                        if let Some(Some(away)) = away.get(index) {
                            text = format!("{text}. {away}");
                        }
                        if let Some(Some(works)) = works.get(index) {
                            text = format!("{text}. Works {works}");
                        }
                        ui.label(text);
                        if cards && crewcraft_proto::service::name_of(address).is_none() {
                            card = Self::card_button(ui, address).or(card.take());
                        }
                        if offered.is_empty() {
                            return;
                        }
                        let change = ui.add_enabled(!busy, Button::selectable(pane.choosing.as_ref() == Some(address), "Change"));
                        // Its name says whom it changes; the row already shows the address.
                        ui.ctx().accesskit_node_builder(change.id, |node| node.set_label(format!("Change {address}")));
                        if matches!(&pane.focus_to, Some(Return::Change(to)) if to == address) {
                            change.request_focus();
                            pane.focus_to = None;
                        }
                        focused |= change.has_focus();
                        if change.clicked() {
                            let open = pane.choosing.as_ref() != Some(address);
                            pane.asking = None;
                            pane.choosing = open.then(|| address.clone());
                            pane.focus_to = open.then_some(Return::Choice);
                        }
                    });
                    let asked = pane.asking.as_ref().filter(|(person, change)| person == address && !(own && *change == MemberChange::Remove));
                    if let Some(change) = asked.map(|(_, change)| *change) {
                        let (text, safe, go) = question(&label, address, change, own);
                        match ask_ui(ui, (&text, safe, go), (!own).then_some(address.as_str()), busy, &mut pane.focus_to, &mut focused) {
                            Answer::Safe => {
                                pane.asking = None;
                                pane.choosing = None;
                                pane.focus_to = Some(Return::Change(address.clone()));
                            }
                            Answer::Go(pressed) => act = Some((address.clone(), change, pressed)),
                            Answer::Waiting => {}
                        }
                    } else if pane.choosing.as_ref() == Some(address) {
                        ui.horizontal_wrapped(|ui| {
                            for (index, change) in offered.iter().enumerate() {
                                let text = choice_text(address, *change, own);
                                let button = ui.add_enabled(!busy, Button::new(text));
                                if !own {
                                    ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("{text}: {address}")));
                                }
                                if index == 0 {
                                    take_focus(&mut pane.focus_to, &Return::Choice, &button);
                                }
                                focused |= button.has_focus();
                                if button.clicked() {
                                    if asks_first(*change, own) {
                                        pane.asking = Some((address.clone(), *change));
                                        pane.focus_to = Some(Return::Safe);
                                    } else {
                                        act = Some((address.clone(), *change, button.id));
                                    }
                                }
                            }
                            let cancel = ui.button("Cancel");
                            focused |= cancel.has_focus();
                            if cancel.clicked() {
                                pane.choosing = None;
                                pane.focus_to = Some(Return::Change(address.clone()));
                            }
                        });
                    }
                    if focused {
                        focus_row = Some(address.clone());
                    }
                });
            }
            // Nobody else can read somebody's own notes.
            let direct = list.changes == Changes::Fixed && !archive && kind.is_none();
            let notes = direct && list.people.len() == 1;
            if looked_into && !notes {
                ui.add_space(8.0);
                Self::look_into_note(ui);
            }
            if service_looks && !direct {
                ui.add_space(8.0);
                Self::service_looks_note(ui);
            }
            ui.add_space(8.0);
            part(ui, ("members-leave", ""), |ui| match list.changes {
                Changes::Fixed if kind.is_some() => {}
                Changes::Fixed if archive => {
                    ui.label("This is an archive. Who is in it cannot be changed.");
                }
                Changes::Fixed => {
                    ui.label("Who is in this conversation cannot be changed. You can hide it from your list.");
                }
                Changes::Any | Changes::RemovalOnly => {
                    if list.changes == Changes::RemovalOnly {
                        ui.label("This conversation takes nobody new. People can leave it or be removed from it.");
                    }
                    if only_owner(&list) {
                        ui.label("You are the only owner. Make someone else an owner before you leave, or hide the room.");
                    } else if pane.asking.as_ref().is_some_and(|(person, change)| *person == me && *change == MemberChange::Remove) {
                        let (text, safe, _) = question(&label, &me, MemberChange::Remove, true);
                        match ask_ui(ui, (&text, safe, leaves), None, busy, &mut pane.focus_to, &mut focus_leave) {
                            Answer::Safe => {
                                pane.asking = None;
                                pane.focus_to = Some(Return::Leave);
                            }
                            Answer::Go(pressed) => act = Some((me.clone(), MemberChange::Remove, pressed)),
                            Answer::Waiting => {}
                        }
                    } else {
                        let leave = ui.add_enabled(!busy, Button::new(leaves));
                        take_focus(&mut pane.focus_to, &Return::Leave, &leave);
                        focus_leave |= leave.has_focus();
                        if leave.clicked() {
                            pane.choosing = None;
                            pane.asking = Some((me.clone(), MemberChange::Remove));
                            pane.focus_to = Some(Return::Safe);
                        }
                    }
                }
            });
        });
        pane.focus_row = focus_row;
        pane.focus_leave = focus_leave;
        if let Some((person, change, pressed)) = act {
            // The button that was pressed goes, or waits disabled: focus leaves it now, so that the answer finds it free
            // however soon it comes.
            ui.memory_mut(|memory| memory.surrender_focus(pressed));
            // For adding and removing the role says nothing; a role change names the one the person saw.
            let seen = pane.list.as_deref().and_then(|list| role_in(list, &person)).unwrap_or(MemberRole::Member);
            pane.changing = Some((person.clone(), change));
            pane.said = None;
            pane.asking = None;
            pane.choosing = None;
            if change == MemberChange::Add {
                // The button that was pressed goes once they are in: the search keeps focus, for the next person.
                pane.focus_to = Some(Return::Find);
            }
            commands.push(Command::ChangeMember { room: room.to_owned(), person, change, seen });
        }
        pane.focus_free = ui.memory(|memory| memory.focused()).is_none();
        if again {
            pane.failed = None;
            commands.push(Command::ShowMembers { room: Some(room.to_owned()) });
        }
        self.actions.extend(commands.into_iter().map(Action::Room));
        if let Some((person, button)) = card {
            self.open_card(&person, Some(button));
        }
        if close {
            self.close_members();
        }
        if let Some(general) = team.as_ref().and_then(general).filter(|_| open_team) {
            self.go_to_room(general);
            self.open_members(general);
        }
    }
}
