//! An administrator says how long messages are kept, on the whole server or in one room (task T639).
//!
//! Owns: the page for that in the dialog of `server_rooms`, which asks the server and shows its answers, and the words the
//! command line and a room's options say too. What goes for good is asked about first, with how much it is.

use crewcraft_client_core::administration::AdminAct;
use crewcraft_client_core::keeping::{Keep, Kept, MAX_DAYS};
use egui::{Label, RichText, Ui};

use crate::server_rooms::{Did, Focus, button};
use crate::{author_text, focus_if, form_field, live_label, one_line};

/// What is chosen on the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    AsServer,
    Forever,
    Days,
}

/// The page. Without a room it is about the whole server.
pub(crate) struct Page {
    /// Its short name, and what it is called.
    room: Option<(String, String)>,
    /// `None` until the server said it.
    kept: Option<Kept>,
    choice: Choice,
    days: String,
    /// What is asked once more before it is done, and how it would be then.
    question: Option<(Keep, Kept)>,
}

/// How long: "forever" or "30 days".
fn days_words(days: u32) -> String {
    if days == 1 { "1 day".to_owned() } else { format!("{days} days") }
}

fn so(keep: Keep) -> String {
    match keep {
        Keep::Days(days) => format!("deleted after {}", days_words(days)),
        Keep::Forever | Keep::AsServer => "kept forever".to_owned(),
    }
}

/// How it is in the room called `room`, or on the whole server.
pub fn kept_line(room: Option<&str>, kept: &Kept) -> String {
    let so = so(kept.period());
    match room {
        None => format!("Messages on this server are {so}, where a room has no time of its own."),
        Some(room) if kept.room == Keep::AsServer => format!("Messages in {room} are {so}, as on the whole server."),
        Some(room) => format!("Messages in {room} are {so}."),
    }
}

/// What goes when it is as `kept` has it.
pub fn older_line(kept: &Kept) -> String {
    let (count, they) = if kept.older == 1 { ("1 is".to_owned(), "It is") } else { (format!("{} are", kept.older), "They are") };
    let so = so(kept.period());
    format!(
        "When messages are {so}, {count} too old already. {they} deleted for good, not before a day from now. What is pinned, reported or has to be kept stays."
    )
}

/// Why a number of days is not one.
pub fn bad_days() -> String {
    format!("Give a number of days from 1 to {MAX_DAYS}.")
}

/// What everybody in a room reads about it.
pub fn room_words(days: u32) -> String {
    format!("Messages here are deleted after {}, unless they are pinned or have to be kept.", days_words(days))
}

/// The days somebody typed.
pub fn typed_days(text: &str) -> Option<u32> {
    text.trim().parse().ok().filter(|days| (1..=MAX_DAYS).contains(days))
}

impl Page {
    pub(crate) fn new(room: Option<(String, String)>) -> Self {
        Self { room, kept: None, choice: Choice::Forever, days: String::new(), question: None }
    }

    fn slug(&self) -> String {
        self.room.as_ref().map(|(slug, _)| slug.clone()).unwrap_or_default()
    }

    pub(crate) fn look(&self) -> AdminAct {
        AdminAct::Kept { room: self.slug() }
    }

    pub(crate) fn act(&self, keep: Keep, now: bool) -> AdminAct {
        AdminAct::KeepFor { room: self.slug(), keep, now }
    }

    /// Whether the server said how it is, so that something can be chosen.
    pub(crate) fn is_known(&self) -> bool {
        self.kept.is_some()
    }

    /// Whether something is asked, which Esc takes back first.
    pub(crate) fn asks(&self) -> bool {
        self.question.is_some()
    }

    pub(crate) fn unask(&mut self) {
        self.question = None;
    }

    pub(crate) fn ask(&mut self, keep: Keep, would: Kept) {
        self.question = Some((keep, would));
    }

    /// The server said how it is now. The choice follows it.
    pub(crate) fn is(&mut self, kept: Kept) {
        let own = if self.room.is_some() { kept.room } else { kept.server };
        self.choice = match own {
            Keep::AsServer => Choice::AsServer,
            Keep::Forever => Choice::Forever,
            Keep::Days(days) => {
                self.days = days.to_string();
                Choice::Days
            }
        };
        self.kept = Some(kept);
        self.question = None;
    }

    pub(crate) fn line(&self) -> Option<String> {
        let name = self.room.as_ref().map(|(_, name)| author_text(name));
        self.kept.as_ref().map(|kept| kept_line(name.as_deref(), kept))
    }

    /// What is chosen, or `None` when the days are no number of days one can say.
    fn chosen(&self) -> Option<Keep> {
        match self.choice {
            Choice::AsServer => Some(Keep::AsServer),
            Choice::Forever => Some(Keep::Forever),
            Choice::Days => typed_days(&self.days).map(Keep::Days),
        }
    }

    pub(crate) fn ui(&mut self, ui: &mut Ui, says: &str, waits: bool, focus_to: &mut Option<Focus>) -> Option<Did> {
        let mut did = None;
        let heading = match &self.room {
            Some((_, name)) => format!("How long messages are kept in {}", author_text(name)),
            None => "How long messages are kept".to_owned(),
        };
        ui.add(Label::new(RichText::new(heading).heading()).wrap());
        let text = "Older messages and their files are deleted for good, for everybody, a day after the change at the earliest. What is pinned, reported or has to be kept stays. People see it under Options in a room. The change is written to the server's audit log with your name.";
        ui.add(Label::new(text).wrap());
        ui.add_space(4.0);
        let says = match self.line() {
            _ if !says.is_empty() => says.to_owned(),
            _ if waits => "Asking the server…".to_owned(),
            line => line.unwrap_or_default(),
        };
        live_label(ui, "crewcraft-server-rooms-says", RichText::new(says));
        ui.add_space(4.0);
        if let Some((keep, would)) = self.question {
            live_label(ui, "crewcraft-server-rooms-question", RichText::new(older_line(&would)));
            ui.horizontal_wrapped(|ui| {
                if button(ui, "Change nothing", None, true, Some((focus_to, Focus::Choice))) {
                    did = Some(Did::Keep);
                }
                if button(ui, "Delete older messages", None, !waits, None) {
                    did = Some(Did::KeepFor { keep, now: true });
                }
            });
            return did;
        }
        if let Some(kept) = self.kept {
            if self.room.is_some() {
                ui.radio_value(&mut self.choice, Choice::AsServer, format!("As on the whole server: {}", so(kept.server)));
            }
            ui.radio_value(&mut self.choice, Choice::Forever, "Keep them forever");
            ui.radio_value(&mut self.choice, Choice::Days, "Delete them after some days");
            if self.choice == Choice::Days {
                let label = ui.label("Days");
                let days = form_field(ui, one_line(&mut self.days).char_limit(5)).labelled_by(label.id);
                focus_if(focus_to, Focus::Days, &days);
            }
            ui.add_space(4.0);
            if button(ui, "Save", None, !waits, Some((focus_to, Focus::Save))) {
                did = Some(match self.chosen() {
                    Some(keep) => Did::KeepFor { keep, now: false },
                    None => Did::BadDays,
                });
            }
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let back = if self.room.is_some() { "Back to the room" } else { "Back to the rooms" };
            if button(ui, back, None, true, Some((focus_to, Focus::Back))) {
                did = Some(Did::Back);
            }
            if ui.button("Done").clicked() {
                did = Some(Did::Close);
            }
        });
        did
    }
}
