//! What people do in a call besides speaking (task T510): the button that raises a hand, and the row of reactions, with
//! what whoever leads the call may do: mute everybody else, take hands down, and the spotlight.
//!
//! Called by `call_bar.rs`, by `call_stage.rs` for what a picture says, by `go_to.rs`, and by `lib.rs` with the app's
//! `CallNow` updates. There is none from a server that does not know these, and then nothing of it shows.

use crewcraft_client_core::call_acts::{CallAct, CallNow};
use crewcraft_client_core::call_roles::{SPEAK, in_words};
use crewcraft_proto::push::{REACTIONS, reaction_name};
use crewcraft_ui_model::Command;
use egui::{Button, Label, ScrollArea, Ui, vec2};

use crate::call_groups::groups_changed;
use crate::call_roles::{changed, roles_text};
use crate::{Action, Window};

#[derive(Default)]
pub(crate) struct Acts {
    now: Option<CallNow>,
    /// Whether the reactions show.
    open: bool,
    /// Why the microphone is about to be muted, until it is.
    muted_why: Option<String>,
    /// The button that shows the reactions, in this frame.
    button: Option<egui::Id>,
}

impl Window {
    /// Whether the person's hand is up; `None` in no call, and where hands cannot be raised.
    pub fn hand_up(&self) -> Option<bool> {
        let now = self.acts.now.as_ref().filter(|_| self.in_call.is_some())?;
        Some(now.hands.contains(&self.email))
    }

    /// Whether the person may mute the others.
    pub(crate) fn leads_call(&self) -> bool {
        self.in_call.is_some() && self.acts.now.as_ref().is_some_and(|now| now.leads)
    }

    /// How the call is, while the app is in one.
    pub(crate) fn call_news(&self) -> Option<&CallNow> {
        self.acts.now.as_ref().filter(|_| self.in_call.is_some())
    }

    pub(crate) fn call_act(&mut self, act: CallAct) {
        self.actions.push(Action::Room(Command::CallAct { act }));
    }

    pub(crate) fn toggle_hand(&mut self) {
        if let Some(up) = self.hand_up() {
            self.call_act(if up { CallAct::LowerHand } else { CallAct::RaiseHand });
        }
    }

    /// The person in the spotlight as pictures know them: nobody is this person.
    pub(crate) fn in_spotlight(&self) -> Option<Option<String>> {
        let person = self.acts.now.as_ref()?.spotlight.clone()?;
        Some(Some(person).filter(|person| *person != self.email))
    }

    /// What a picture of `person` says besides whose it is.
    pub(crate) fn act_words(&self, person: Option<&String>) -> String {
        let Some(now) = &self.acts.now else { return String::new() };
        let person = person.unwrap_or(&self.email);
        let mut words = String::new();
        if now.hands.contains(person) {
            words.push_str(", hand up");
        }
        if now.held.contains(person) {
            words.push_str(", on hold");
        }
        if let Some(reaction) = now.reactions.iter().find(|reaction| reaction.person == *person) {
            words.push_str(", ");
            words.push_str(reaction_name(reaction.reaction).unwrap_or_default());
        }
        words
    }

    /// The app is in another call than before, or in none.
    pub(crate) fn call_acts_anew(&mut self) {
        self.acts = Acts::default();
        self.call_roles = Default::default();
    }

    pub(crate) fn call_now(&mut self, now: CallNow) {
        if self.in_call.is_none() {
            return;
        }
        let me = self.email.clone();
        let mut says = Vec::new();
        // What was so when the person came is in the bar; only what changes since is said.
        if let Some(before) = &self.acts.now {
            for person in now.hands.iter().filter(|person| !before.hands.contains(person)) {
                says.push(if *person == me { "Your hand is up.".to_owned() } else { format!("{person} raised a hand.") });
            }
            if before.hands.contains(&me) && !now.hands.contains(&me) {
                says.push("Your hand is down.".to_owned());
            }
            for person in now.held.iter().filter(|person| !before.held.contains(person) && **person != me) {
                says.push(format!("{person} put the call on hold."));
            }
            for person in before.held.iter().filter(|person| !now.held.contains(person) && **person != me) {
                says.push(format!("{person} is not on hold any more."));
            }
            if now.spotlight != before.spotlight {
                says.push(match &now.spotlight {
                    Some(person) if *person == me => "You are in the spotlight.".to_owned(),
                    Some(person) => format!("{person} is in the spotlight."),
                    None => "Nobody is in the spotlight any more.".to_owned(),
                });
            }
            says.extend(groups_changed(before.groups.as_ref(), now.groups.as_ref(), &me, &|person| self.in_call_as(person).to_owned()));
            let last = before.reactions.iter().map(|reaction| reaction.number).max().unwrap_or(0);
            for reaction in now.reactions.iter().filter(|reaction| reaction.number > last && reaction.person != me) {
                says.push(format!("{}: {}.", reaction.person, reaction_name(reaction.reaction).unwrap_or_default()));
            }
            let muted = now.muted_ms > before.muted_ms;
            if muted && now.muted_by == me {
                says.push("You muted everybody else.".to_owned());
            } else if muted && self.call_muted() == Some(false) {
                self.acts.muted_why = Some(format!("{} muted everybody else.", now.muted_by));
            }
        }
        // What the person may not do is said also when it was so before they came.
        let (lost, got) = changed(self.acts.now.as_ref(), &now, &me);
        if got != 0 {
            says.push(format!("You may {} now.", in_words(got)));
        }
        if lost != 0 {
            let words = format!("Only presenters may {} now.", in_words(lost));
            if lost & SPEAK != 0 && self.call_muted() == Some(false) {
                self.acts.muted_why = Some(words);
            } else {
                says.push(words);
            }
        }
        if !says.is_empty() {
            self.announce_of_call(says.join(" "));
        }
        self.acts.now = Some(now);
    }

    /// What is said once the microphone is muted.
    pub(crate) fn muted_words(&mut self) -> String {
        let why = self.acts.muted_why.take().map(|why| why + " ").unwrap_or_default();
        why + "Your microphone is muted."
    }

    /// The buttons in the call bar.
    pub(crate) fn act_buttons(&mut self, ui: &mut Ui, height: f32) {
        let Some(up) = self.hand_up() else { return };
        if ui.add(Button::new(if up { "Lower hand" } else { "Raise hand" }).min_size(vec2(0.0, height))).clicked() {
            self.toggle_hand();
        }
        let open = self.acts.open;
        let react = ui.add(Button::new("React").selected(open).frame_when_inactive(true).min_size(vec2(0.0, height)));
        self.acts.button = Some(react.id);
        if react.on_hover_text(if open { "Hide the reactions" } else { "Show the reactions" }).clicked() {
            self.acts.open = !open;
        }
        self.presenters_button(ui, height);
        self.ring_in_button(ui, height);
        self.groups_button(ui, height);
    }

    /// Below them: the reactions while they show, and whose hand is up and who reacts.
    pub(crate) fn act_rows(&mut self, ui: &mut Ui, height: f32) {
        let Some(now) = self.acts.now.clone().filter(|_| self.in_call.is_some()) else { return };
        if self.acts.open {
            let scope = egui::UiBuilder::new().scope_id(egui::Id::unique("crewcraft-call-reactions"));
            ui.scope_builder(scope, |ui| {
                // One row that moves on a phone. Where there is a mouse, its bar would lie over these low buttons.
                if height > 0.0 {
                    let row = ScrollArea::horizontal().id_salt("crewcraft-call-reactions");
                    row.show(ui, |ui| ui.horizontal(|ui| self.reactions(ui, &now, height)));
                } else {
                    ui.horizontal_wrapped(|ui| self.reactions(ui, &now, height));
                }
            });
        }
        if let Some(roles) = &now.roles {
            self.presenters_rows(ui, roles, height);
        }
        self.groups_row(ui, &now, height, self.acts.button);
        let called = |person: &String| if *person == self.email { "you".to_owned() } else { person.clone() };
        if let Some(text) = roles_text(&now, &self.email) {
            ui.add(Label::new(text).wrap());
        }
        // Whoever leads the call goes there when a group asks for them.
        let in_group =
            |person: &String| Some(now.group(person)).filter(|group| *group != 0).map(|group| format!(" (group {group})")).unwrap_or_default();
        let mut says = Vec::new();
        if !now.hands.is_empty() {
            says.push(format!("Hands up: {}.", now.hands.iter().map(|person| called(person) + &in_group(person)).collect::<Vec<_>>().join(", ")));
        }
        if !now.held.is_empty() {
            says.push(format!("On hold: {}.", now.held.iter().map(called).collect::<Vec<_>>().join(", ")));
        }
        if !now.rung.is_empty() {
            says.push(format!("Being rung: {}.", now.rung.join(", ")));
        }
        if let Some(person) = &now.spotlight {
            says.push(format!("In the spotlight: {}.", called(person)));
        }
        for reaction in &now.reactions {
            says.push(format!("{}: {}.", called(&reaction.person), reaction_name(reaction.reaction).unwrap_or_default()));
        }
        if !says.is_empty() {
            ui.add(Label::new(says.join(" ")).truncate());
        }
    }

    fn reactions(&mut self, ui: &mut Ui, now: &CallNow, height: f32) {
        let mut acts: Vec<(String, CallAct)> = REACTIONS.iter().zip(1..).map(|(name, code)| ((*name).to_owned(), CallAct::React(code))).collect();
        let reactions = acts.len();
        if now.leads {
            acts.push(("Mute everybody else".to_owned(), CallAct::MuteOthers));
            if now.hands.len() > 1 {
                acts.push(("Lower all hands".to_owned(), CallAct::LowerHands));
            }
            let others = |person: &&String| **person != self.email;
            acts.extend(now.hands.iter().filter(others).map(|who| (format!("Lower the hand of {who}"), CallAct::LowerHandOf(who.clone()))));
            if now.spotlight.is_some() {
                acts.push(("End the spotlight".to_owned(), CallAct::EndSpotlight));
            }
            // The server knows no guest in what people do in a call.
            let staff = |person: &String| !crewcraft_proto::guest::is_guest(person);
            let shown = self.people_shown().into_iter().filter(|person| now.spotlight.as_ref() != Some(person) && staff(person));
            let named = |who: &String| if *who == self.email { "yourself".to_owned() } else { who.clone() };
            acts.extend(shown.map(|who| (format!("Spotlight {}", named(&who)), CallAct::Spotlight(who))));
        }
        for (at, (text, act)) in acts.into_iter().enumerate() {
            if at == reactions {
                ui.add_space(12.0);
            }
            let font = egui::TextStyle::Button.resolve(ui.style());
            let words = ui.painter().layout_no_wrap(text.clone(), font, ui.visuals().text_color()).size().x;
            if height == 0.0 && words + 2.0 * ui.spacing().button_padding.x > ui.available_size_before_wrap().x {
                ui.end_row();
            }
            // A name of its own, so that the focus stays on it when the ones before it come and go. In a scope of its own
            // it does not begin a new line by itself.
            let button = ui.push_id(&text, |ui| ui.add(Button::new(&text).wrap_mode(egui::TextWrapMode::Extend).min_size(vec2(0.0, height)))).inner;
            if button.gained_focus() {
                button.scroll_to_me(None);
            }
            if button.clicked() {
                // These go once they did what they say: the focus must not go with them.
                let goes = !matches!(act, CallAct::React(_) | CallAct::MuteOthers);
                if let Some(stays) = self.acts.button.filter(|_| goes && button.has_focus()) {
                    ui.memory_mut(|memory| memory.request_focus(stays));
                }
                self.call_act(act);
            }
        }
    }
}
