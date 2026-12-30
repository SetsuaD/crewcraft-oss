//! Somebody left, and an administrator ends their place on the server (task T573): what that means is shown first, then it can
//! be done.
//!
//! Owns: the part of a person's page that does it, and `farewell_lines`, the words the command line says too. Called by:
//! `administration`, which owns the page and asks the server. Does not own: which rooms get which owner (the server's `leaving`).

use crewcraft_client_core::administration::{AdminAct, Farewell};
use egui::{Button, Key, Label, TextEdit, Ui};

use crate::administration::{Did, Focus, MAX_ADDRESS_CHARS, Question, ui_button};
use crate::{author_text, focus_if};

/// What is asked before somebody is taken out.
#[derive(Default)]
pub(crate) struct Leaving {
    /// The colleague who gets the rooms only this person owns, as written.
    pub(crate) successor: String,
    /// What the server said it would mean, and with which colleague.
    pub(crate) seen: Option<(String, Farewell)>,
}

impl Leaving {
    fn successor(&self) -> String {
        self.successor.trim().to_lowercase()
    }
}

/// What it means, one sentence for each room that has another owner or none.
pub fn farewell_lines(farewell: &Farewell) -> Vec<String> {
    let Farewell { devices, rooms, conversations, handed, kept, more } = farewell;
    let mut lines = vec![
        format!("Devices that stop working: {devices}. Rooms they are taken out of: {rooms}."),
        format!("Direct messages and archives, which stay as they are: {conversations}."),
    ];
    lines.extend(handed.iter().map(|(room, owner)| format!("New owner of {}: {}.", author_text(room), author_text(owner))));
    lines.extend(kept.iter().map(|room| format!("Still theirs, because nobody else there can become the owner: {}.", author_text(room))));
    if *more {
        lines.push("There are more rooms like these.".to_owned());
    }
    lines
}

pub(crate) fn lines_ui(ui: &mut Ui, farewell: &Farewell) {
    for line in farewell_lines(farewell) {
        ui.add(Label::new(line).wrap());
    }
}

/// The part of the page of `person`; `asks` once "They left…" was pressed.
pub(crate) fn leaving_ui(ui: &mut Ui, person: &str, leaving: &mut Leaving, (asks, waits): (bool, bool), focus_to: &mut Option<Focus>) -> Option<Did> {
    if !asks {
        return ui_button(ui, "They left…", !waits, focus_to, Focus::Leaves).then_some(Did::Question(Question::Leaves));
    }
    let mut did = None;
    let text = "Did they leave? Then none of their devices works any more, and they are taken out of every room. What they wrote stays. See first what it means for the rooms only they own.";
    ui.add(Label::new(text).wrap());
    let label = ui.add(Label::new("Colleague who gets those rooms, where they are a member (optional)").wrap());
    let field = TextEdit::singleline(&mut leaving.successor).char_limit(MAX_ADDRESS_CHARS).desired_width(f32::INFINITY);
    let field = ui.add(field).labelled_by(label.id);
    focus_if(focus_to, Focus::Successor, &field);
    let enter = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
    let successor = leaving.successor();
    // What was said with another colleague is not what would happen now.
    let seen = leaving.seen.as_ref().filter(|(with, _)| *with == successor).map(|(_, farewell)| farewell);
    if let Some(farewell) = seen {
        lines_ui(ui, farewell);
    }
    let act = |now| Did::Act(AdminAct::Leaves { person: person.to_owned(), successor: successor.clone(), now });
    ui.horizontal_wrapped(|ui| {
        if seen.is_some() {
            if ui_button(ui, "Take them out", !waits, focus_to, Focus::TakeOut) {
                did = Some(act(true));
            }
        } else if ui.add_enabled(!waits, Button::new("See what it means")).clicked() || (enter && !waits) {
            did = Some(act(false));
        }
        if ui.button("Keep").clicked() {
            did = Some(Did::Keep);
        }
    });
    did
}
