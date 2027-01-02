//! Who is writing a message in the open room (task T483): the line above the message box, and saying so of the person.
//!
//! Owns: `Writing`, a field of `Window`. The app says who writes with `Update::Writing`; the window says that the person
//! does with `Command::Writing`. Only the room's own message box counts: not a thread's, nor a message being edited.

use crewcraft_ui_model::Command;
use egui::{Align, Label, Layout, RichText, Ui, UiBuilder};

use crate::{Action, Window};

/// The app says that the person writes at most this often, in seconds. The server counts one for twice that.
const SAY_EVERY: f64 = 3.0;

#[derive(Debug, Default)]
pub(crate) struct Writing {
    /// Whether the server says who writes.
    pub offered: bool,
    room: String,
    people: Vec<String>,
    /// Where and when the app last said that the person writes.
    said: Option<(String, f64)>,
}

impl Writing {
    pub fn told(&mut self, room: String, people: Vec<String>) {
        (self.room, self.people) = (room, people);
    }

    /// What was being written is sent or gone: what is written next is said at once.
    pub fn sent(&mut self) {
        self.said = None;
    }
}

fn words(people: &[String]) -> String {
    match people {
        [] => String::new(),
        [one] => format!("{one} is writing"),
        [one, other] => format!("{one} and {other} are writing"),
        many => format!("{} people are writing", many.len()),
    }
}

impl Window {
    /// The line above the message box of `room`. Its place is always kept, so that nothing moves when somebody begins.
    pub(crate) fn writing_ui(&self, ui: &mut Ui, room: &str) {
        if !self.writing.offered {
            return;
        }
        let height = ui.text_style_height(&egui::TextStyle::Small);
        let (_, place) = ui.allocate_space(egui::vec2(ui.available_width(), height));
        if self.writing.room == room && !self.writing.people.is_empty() {
            let mut line = ui.new_child(UiBuilder::new().max_rect(place).layout(Layout::left_to_right(Align::Center)));
            line.add(Label::new(RichText::new(words(&self.writing.people)).small().weak()).truncate());
        }
    }

    /// The person changed the text of their message in `room` to `self.draft`.
    pub(crate) fn say_writing(&mut self, ui: &Ui, room: &str) {
        let now = ui.input(|input| input.time);
        let lately = self.writing.said.as_ref().is_some_and(|(there, said)| there == room && now - said < SAY_EVERY);
        if self.writing.offered && !lately && !self.composer.draft(room).trim().is_empty() {
            self.writing.said = Some((room.to_owned(), now));
            self.actions.push(Action::Room(Command::Writing { room: room.to_owned() }));
        }
    }
}
