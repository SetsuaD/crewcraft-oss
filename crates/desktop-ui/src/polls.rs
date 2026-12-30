//! Polls in a room (task T488).
//!
//! Owns: the Poll button by the composer and its dialog, and how a poll reads in the conversation: its message shows the
//! question, the choices to press, and how many chose each. The app says what the polls of the open room are with
//! `Update::Polls`.
//!
//! What the person chooses shows at once; the server's next answer says how it is.

use std::collections::{BTreeMap, HashMap};

use crewcraft_client_core::polls::{MAX_CHOICE_CHARS, MAX_CHOICES, MAX_QUESTION_CHARS, MIN_CHOICES, NewPoll, Poll, Polls as Told, Problem};
use crewcraft_ui_model::Command;
use egui::{Align, Align2, Button, Id, Key, Layout, RichText, ScrollArea, TextEdit, Ui, pos2, vec2};

use crate::{Action, MessageAction, PHONE_MAX_WIDTH, Return, TOUCH_TARGET, Window, focus_if, list_height, live_label, scrolled};

/// What is wrong with a poll that is being written.
pub fn problem_words(problem: Problem) -> String {
    match problem {
        Problem::Question => "Write a question.".to_owned(),
        Problem::Choices => format!("Write {MIN_CHOICES} to {MAX_CHOICES} choices."),
        Problem::TooLong => format!("A question can have {MAX_QUESTION_CHARS} characters, and a choice {MAX_CHOICE_CHARS}."),
        Problem::Same => "Two choices are the same.".to_owned(),
    }
}

/// How many chose, and what a person should know before they do.
pub fn state_words(poll: &Poll) -> String {
    let people = match poll.people {
        0 => "Nobody has voted".to_owned(),
        1 => "1 person voted".to_owned(),
        many => format!("{many} people voted"),
    };
    let names = if poll.named { "everybody here can see who chose what" } else { "nobody here sees who chose what" };
    if poll.closed { format!("Closed. {people}; {names}.") } else { format!("{people}; {names}.") }
}

/// The poll that is being written.
struct Form {
    room: String,
    question: String,
    choices: Vec<String>,
    several: bool,
    named: bool,
    sent: bool,
    says: String,
    /// The box to put the focus in: 0 the question, then the choices.
    focus: Option<usize>,
}

#[derive(Default)]
pub(crate) struct Polls {
    pub(crate) offered: bool,
    /// The button was pressed.
    asked: bool,
    form: Option<Form>,
    rooms: HashMap<String, Told>,
    /// The poll whose names show.
    names: Option<(String, u64)>,
    /// The poll that is to be closed, once the person says so again.
    closing: Option<(String, u64)>,
}

/// The polls of the conversation that is drawn.
#[derive(Default)]
pub(crate) struct Shown {
    polls: BTreeMap<u64, Poll>,
    /// The poll whose names show, with the names.
    names: Option<(u64, Vec<(u8, String)>)>,
    closing: Option<u64>,
}

impl Shown {
    pub(crate) fn at(&self, cursor: u64) -> Option<&Poll> {
        self.polls.get(&cursor)
    }

    /// The same for the thread pane, where one chooses but does not close a poll: the conversation asks before that.
    pub(crate) fn in_thread(mut self) -> Self {
        self.closing = None;
        self.polls.values_mut().for_each(|poll| poll.may_close = false);
        self
    }

    /// The choices of the poll at `cursor` under its question. `open`: whether one can be pressed.
    pub(crate) fn ui(&self, ui: &mut Ui, cursor: u64, open: bool, focus_to: &mut Option<Return>) -> Option<MessageAction> {
        let poll = self.at(cursor)?;
        let mut action = None;
        let width = ui.available_width().min(320.0);
        // Read from the left, on whichever side the bubble is.
        ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            let names = self.names.as_ref().filter(|(of, _)| *of == cursor).map(|(_, names)| names);
            for (at, (choice, votes)) in poll.choices.iter().enumerate() {
                let bit = 1 << at;
                let mut chosen = poll.mine & bit != 0;
                let text = format!("{choice}  {votes}");
                let pressed = ui
                    .add_enabled_ui(open && !poll.closed, |ui| {
                        let button = if poll.several { ui.checkbox(&mut chosen, text) } else { ui.radio(chosen, text) };
                        let label = if *votes == 1 { format!("{choice}, 1 vote") } else { format!("{choice}, {votes} votes") };
                        ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(label));
                        if button.gained_focus() {
                            button.scroll_to_me(None);
                        }
                        button.clicked()
                    })
                    .inner;
                if pressed {
                    let others = if poll.several { poll.mine & !bit } else { 0 };
                    action = Some(MessageAction::Vote(cursor, others | (poll.mine & bit ^ bit)));
                }
                let (rect, _) = ui.allocate_exact_size(vec2(width, 4.0), egui::Sense::hover());
                let line = ui.visuals().widgets.noninteractive.bg_stroke.color;
                ui.painter().rect_filled(rect, 2.0, line);
                let part = *votes as f32 / poll.people.max(1) as f32;
                let full = egui::Rect::from_min_max(rect.min, pos2(rect.left() + rect.width() * part, rect.bottom()));
                ui.painter().rect_filled(full, 2.0, ui.visuals().text_color());
                let of: Vec<&str> = names.into_iter().flatten().filter(|(of, _)| usize::from(*of) == at).map(|(_, person)| person.as_str()).collect();
                if !of.is_empty() {
                    ui.add(egui::Label::new(RichText::new(of.join(", ")).small()).wrap());
                }
                ui.add_space(4.0);
            }
            ui.add(egui::Label::new(RichText::new(state_words(poll)).small()).wrap());
            if self.closing == Some(cursor) {
                ui.label("Close this poll? Nobody can vote then.");
            }
            ui.horizontal_wrapped(|ui| {
                if self.closing == Some(cursor) {
                    let keep = ui.button("Keep open");
                    focus_if(focus_to, Return::KeepPoll(cursor), &keep);
                    if keep.clicked() {
                        action = Some(MessageAction::KeepPoll);
                    }
                    if ui.button("Close it").clicked() {
                        action = Some(MessageAction::ClosePoll(cursor));
                    }
                    return;
                }
                if poll.named && poll.people > 0 {
                    let who = ui.add(Button::selectable(names.is_some(), "Who chose what").frame_when_inactive(true));
                    if who.clicked() {
                        action = Some(MessageAction::PollNames(cursor, names.is_none()));
                    }
                }
                if poll.may_close && !poll.closed && open {
                    let close = ui.button("Close poll");
                    focus_if(focus_to, Return::ClosePoll(cursor), &close);
                    if close.clicked() {
                        action = Some(MessageAction::AskClosePoll(cursor));
                    }
                }
            });
        });
        action
    }
}

impl Polls {
    pub(crate) fn dialog_open(&self) -> bool {
        self.form.is_some()
    }

    pub(crate) fn button_ui(&mut self, ui: &mut Ui, focus_to: &mut Option<Return>) {
        if !self.offered {
            return;
        }
        let button = ui.button("Poll");
        focus_if(focus_to, Return::NewPoll, &button);
        if button.clicked() {
            self.asked = true;
        }
        if button.gained_focus() {
            button.scroll_to_me(None);
        }
    }

    pub(crate) fn told(&mut self, room: String, polls: Told) {
        self.rooms.insert(room, polls);
    }

    /// Show at once what the person chose.
    fn choose(&mut self, room: &str, cursor: u64, choices: u16) {
        let poll = self.rooms.get_mut(room).and_then(|told| told.polls.iter_mut().find(|poll| poll.cursor == cursor));
        let Some(poll) = poll else { return };
        for (at, (_, votes)) in poll.choices.iter_mut().enumerate() {
            let (was, is) = (poll.mine >> at & 1, choices >> at & 1);
            *votes = (*votes + u32::from(is)).saturating_sub(u32::from(was));
        }
        poll.people = (poll.people + u32::from(choices != 0)).saturating_sub(u32::from(poll.mine != 0));
        poll.mine = choices;
    }
}

impl Window {
    /// The polls of `room`, to draw its conversation with.
    pub(crate) fn polls_in(&self, room: &str) -> Shown {
        let Some(told) = self.polls.rooms.get(room).filter(|_| self.polls.offered) else { return Shown::default() };
        let here = |of: &Option<(String, u64)>| of.as_ref().filter(|(of, _)| of == room).map(|(_, cursor)| *cursor);
        Shown {
            polls: told.polls.iter().map(|poll| (poll.cursor, poll.clone())).collect(),
            names: here(&self.polls.names).map(|cursor| (cursor, told.names.clone())),
            closing: here(&self.polls.closing),
        }
    }

    pub(crate) fn poll_action(&mut self, room: &str, action: MessageAction) {
        let room = room.to_owned();
        match action {
            MessageAction::Vote(cursor, choices) => {
                self.polls.choose(&room, cursor, choices);
                self.actions.push(Action::Room(Command::Vote { room, cursor, choices }));
            }
            MessageAction::PollNames(cursor, show) => {
                self.polls.names = show.then(|| (room.clone(), cursor));
                // The names that are there are of another poll.
                if let Some(told) = self.polls.rooms.get_mut(&room) {
                    told.names.clear();
                }
                self.actions.push(Action::Room(Command::PollNames { room, cursor: show.then_some(cursor) }));
            }
            MessageAction::AskClosePoll(cursor) => {
                self.polls.closing = Some((room, cursor));
                self.focus_to = Some(Return::KeepPoll(cursor));
            }
            MessageAction::KeepPoll => self.keep_poll(),
            MessageAction::ClosePoll(cursor) => {
                self.polls.closing = None;
                self.focus_to = Some(Return::Message(cursor));
                self.actions.push(Action::Room(Command::ClosePoll { room, cursor }));
            }
            _ => {}
        }
    }

    pub(crate) fn closing_poll(&self, room: &str) -> bool {
        self.polls.closing.as_ref().is_some_and(|(of, _)| of == room)
    }

    /// The poll stays open after all.
    pub(crate) fn keep_poll(&mut self) {
        self.focus_to = self.polls.closing.take().map(|(_, cursor)| Return::ClosePoll(cursor));
    }

    pub(crate) fn poll_posted(&mut self, answer: Result<(), String>) {
        let Some(form) = self.polls.form.as_mut().filter(|form| form.sent) else { return };
        match answer {
            Ok(()) => {
                self.polls.form = None;
                self.focus_to = Some(Return::Composer);
                self.announce("The poll is asked.".to_owned());
            }
            Err(why) => (form.sent, form.says) = (false, why),
        }
    }

    pub(crate) fn new_poll(&mut self) {
        if let Some(room) = self.rooms.selected().filter(|room| self.takes_posts(room)) {
            let choices = vec![String::new(); MIN_CHOICES];
            let form = Form {
                room: room.to_owned(),
                question: String::new(),
                choices,
                several: false,
                named: false,
                sent: false,
                says: String::new(),
                focus: Some(0),
            };
            self.polls.form = Some(form);
        }
    }

    /// The dialog for a new poll, over whatever the window shows. Esc closes it.
    pub(crate) fn polls_ui(&mut self, ui: &mut Ui) {
        if std::mem::take(&mut self.polls.asked) {
            self.new_poll();
        }
        let Some(form) = &mut self.polls.form else { return };
        let (mut post, mut close) = (false, false);
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-new-poll");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(440.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            scrolled(ui, |ui| {
                ui.heading("Ask a poll");
                let height = list_height(ui, 200.0);
                let list = ScrollArea::vertical().id_salt("poll").max_height(height).min_scrolled_height(height).auto_shrink([false, true]);
                list.show(ui, |ui| {
                    form_ui(ui, form);
                });
                live_label(ui, "crewcraft-new-poll-says", RichText::new(&form.says).color(ui.visuals().warn_fg_color));
                ui.horizontal_wrapped(|ui| {
                    post = ui.add_enabled(!form.sent, Button::new("Ask it")).clicked();
                    close = ui.button("Cancel").clicked();
                });
            });
        });
        // Once it is sent the answer decides, so that what was written is neither lost nor asked twice.
        if form.sent {
            return;
        }
        if post {
            let line = |text: &String| text.trim().to_owned();
            let choices = form.choices.iter().map(line).filter(|choice| !choice.is_empty()).collect();
            let poll = NewPoll { question: line(&form.question), choices, several: form.several, named: form.named };
            if let Some(problem) = poll.problem() {
                form.says = problem_words(problem);
                form.focus = Some(if problem == Problem::Question { 0 } else { 1 });
            } else {
                form.sent = true;
                form.says.clear();
                self.actions.push(Action::Room(Command::PostPoll { room: form.room.clone(), poll }));
            }
        } else if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            self.polls.form = None;
            self.focus_to = Some(Return::NewPoll);
        }
    }
}

/// What is asked, the choices, and how they are chosen from.
fn form_ui(ui: &mut Ui, form: &mut Form) {
    let mut focus = form.focus.take();
    let mut line = |ui: &mut Ui, name: String, text: &mut String, chars: usize, number: usize| {
        let label = ui.label(name);
        let edit = ui.add(TextEdit::singleline(text).id_salt(("poll", number)).char_limit(chars).desired_width(f32::INFINITY)).labelled_by(label.id);
        if focus == Some(number) {
            focus = None;
            edit.request_focus();
        }
        if edit.gained_focus() {
            edit.scroll_to_me(None);
        }
        // Enter goes on to the next line.
        edit.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter))
    };
    let mut next = line(ui, "Question".to_owned(), &mut form.question, MAX_QUESTION_CHARS, 0).then_some(1);
    for (at, choice) in form.choices.iter_mut().enumerate() {
        if line(ui, format!("Choice {}", at + 1), choice, MAX_CHOICE_CHARS, at + 1) {
            next = Some(at + 2);
        }
    }
    let more = form.choices.len() < MAX_CHOICES;
    if more && ui.button("Add a choice").clicked() {
        next = Some(form.choices.len() + 1);
    }
    if let Some(next) = next {
        if next > form.choices.len() && more {
            form.choices.push(String::new());
        }
        form.focus = Some(next.min(form.choices.len()));
    }
    ui.checkbox(&mut form.several, "People can choose several");
    ui.checkbox(&mut form.named, "Everybody here can see who chose what");
}
