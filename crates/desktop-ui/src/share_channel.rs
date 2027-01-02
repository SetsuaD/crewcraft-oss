//! Sharing a channel with other teams, in the channel's Members pane (T539, REQUIREMENTS 2.2 "Teams and channels").
//!
//! Owns: which channels several teams share, as the worker last listed them (`Sharing`), the buttons that share one or
//! stop it with their question, and what came of it. `members.rs` draws them below the channel's name and topic;
//! `room_list.rs` marks such a channel. Nothing is changed here: `Command::ShareChannel` goes to the worker, and the pane
//! shows it once the server's list has it.
//!
//! Whoever leads the channel shares it with any other team they lead, and whoever leads one of the two teams stops it.
//!
//! Keyboard focus: the question has it on Cancel; after the answer it is on the button for that team again, which by then
//! does the opposite.

use std::collections::BTreeMap;

use crewcraft_proto::teams::{MAX_SHARED_WITH, SharedChannel, Team};
use crewcraft_ui_model::Command;
use egui::{Button, Id, RichText, Ui};

use crate::new_room::part;
use crate::teams::{general, leads};
use crate::{Window, live_label};

/// Sharing one channel with the team `team`, called `name`, or no longer.
#[derive(Clone, PartialEq, Eq)]
struct Choice {
    team: String,
    name: String,
    on: bool,
}

#[derive(PartialEq, Eq)]
enum Focus {
    /// The question's safe answer.
    Cancel,
    /// The button for this team, once it can be pressed, unless the person has moved on.
    Button(String),
}

#[derive(Default)]
pub(crate) struct Sharing {
    offered: bool,
    /// By channel, the short name and the name of each of its teams, the one it was made in first.
    channels: BTreeMap<String, Vec<(String, String)>>,
    /// The channel the rest is about.
    of: Option<String>,
    asking: Option<Choice>,
    /// What was sent and is not answered yet, and for which channel.
    sending: Option<(String, Choice)>,
    /// What the last change came to, and whether that is a refusal.
    said: Option<(String, bool)>,
    focus_to: Option<Focus>,
    /// The question's two buttons as last drawn. Focus that is still on one after the question went (a phone's Back, or
    /// somebody else's change) is free.
    question: Option<[Id; 2]>,
}

impl Sharing {
    /// What the server has now.
    pub(crate) fn listed(&mut self, offered: bool, channels: Vec<SharedChannel>) {
        self.offered = offered;
        self.channels = channels.into_iter().map(|channel| (channel.room, channel.teams)).collect();
    }

    pub(crate) fn is_shared(&self, room: &str) -> bool {
        self.channels.contains_key(room)
    }

    /// The names of the teams that share `room`, as words: "A, B and C".
    pub(crate) fn names(&self, room: &str) -> Option<String> {
        let names: Vec<&str> = self.channels.get(room)?.iter().map(|(_, name)| name.as_str()).collect();
        let (last, others) = names.split_last()?;
        Some(format!("{} and {last}", others.join(", ")))
    }

    /// Esc in the pane that shows `room`: put the question away, if it is asked there. Whether it was.
    pub(crate) fn unask(&mut self, room: Option<&str>) -> bool {
        let Some(asked) = self.asking.take().filter(|_| self.of.as_deref() == room) else { return false };
        self.focus_to = Some(Focus::Button(asked.team));
        true
    }

    /// What the person can do about `room`, which they lead, or do not. An `archive` is shared with nobody new.
    fn choices(&self, room: &str, leads_here: bool, archive: bool, teams: &[Team]) -> Vec<Choice> {
        let has = self.channels.get(room).map(Vec::as_slice).unwrap_or_default();
        let led = |short: &str| teams.iter().any(|team| team.team == short && leads(team));
        let stop = has.iter().skip(1).filter(|(team, _)| leads_here || led(team));
        let mut choices: Vec<Choice> = stop.map(|(team, name)| Choice { team: team.clone(), name: name.clone(), on: false }).collect();
        if self.offered && leads_here && !archive && has.len() <= MAX_SHARED_WITH {
            let is_in = |team: &Team| has.iter().any(|(short, _)| *short == team.team) || team.channels.iter().any(|(channel, _)| channel == room);
            // A team of which the person is not told what General is, is not one they can share with.
            let open = teams.iter().filter(|team| leads(team) && !is_in(team) && general(team).is_some());
            choices.extend(open.map(|team| Choice { team: team.team.clone(), name: team.name.clone(), on: true }));
        }
        choices
    }

    /// The buttons for `room`, called `label`, with the question of the one that was pressed. What they send goes into
    /// `commands`.
    pub(crate) fn share_ui(
        &mut self,
        ui: &mut Ui,
        (room, label): (&str, &str),
        leads_here: bool,
        archive: bool,
        teams: &[Team],
        commands: &mut Vec<Command>,
    ) {
        if self.of.as_deref() != Some(room) {
            (self.of, self.asking, self.said, self.focus_to) = (Some(room.to_owned()), None, None, None);
        }
        let choices = self.choices(room, leads_here, archive, teams);
        // Somebody else did it meanwhile: there is nothing left to ask.
        if let Some(asked) = self.asking.take_if(|asked| !choices.contains(asked)) {
            self.focus_to = Some(Focus::Button(asked.team));
        }
        if choices.is_empty() && self.said.is_none() && self.sending.is_none() {
            return;
        }
        ui.add_space(8.0);
        let waiting = self.sending.is_some();
        if let Some(asked) = self.asking.clone() {
            self.question_ui(ui, (room, label), asked, waiting, commands);
        } else {
            for choice in choices {
                let says = if choice.on { format!("Share with {}", choice.name) } else { format!("Stop sharing with {}", choice.name) };
                let button = part(ui, ("share-with", &choice.team), |ui| ui.add_enabled(!waiting, Button::new(says).wrap()));
                let ours = |to: &mut Focus| *to == Focus::Button(choice.team.clone());
                let free = |on: Id| self.question.is_some_and(|question| question.contains(&on));
                if !waiting && self.focus_to.take_if(ours).is_some() && ui.memory(|memory| memory.focused().is_none_or(free)) {
                    button.request_focus();
                }
                if button.clicked() {
                    self.asking = Some(choice);
                    self.focus_to = Some(Focus::Cancel);
                }
            }
        }
        let warn = ui.visuals().warn_fg_color;
        match (&self.sending, &self.said) {
            (Some((_, Choice { name, on: true, .. })), _) => live_label(ui, "crewcraft-share-said", RichText::new(format!("Sharing with {name}..."))),
            (Some((_, Choice { name, .. })), _) => live_label(ui, "crewcraft-share-said", RichText::new(format!("Stopping sharing with {name}..."))),
            (None, Some((said, true))) => live_label(ui, "crewcraft-share-said", RichText::new(said).color(warn)),
            (None, Some((said, false))) => live_label(ui, "crewcraft-share-said", RichText::new(said)),
            (None, None) => {}
        }
    }

    fn question_ui(&mut self, ui: &mut Ui, (room, label): (&str, &str), asked: Choice, waiting: bool, commands: &mut Vec<Command>) {
        let Choice { team, name, on } = asked.clone();
        let (question, go) = if on {
            (
                format!("Share {label} with {name}? Everyone in {name} can then read all of it, older messages and files too, and write in it."),
                "Share",
            )
        } else {
            (format!("Stop sharing {label} with {name}? Whoever is in none of the channel's other teams can no longer open it."), "Stop sharing")
        };
        live_label(ui, "crewcraft-share-question", RichText::new(question));
        ui.horizontal_wrapped(|ui| {
            let cancel = ui.button("Cancel");
            if self.focus_to.take_if(|to| *to == Focus::Cancel).is_some() {
                cancel.request_focus();
            }
            let go = ui.add_enabled(!waiting, Button::new(go));
            self.question = Some([cancel.id, go.id]);
            if !cancel.clicked() && !go.clicked() {
                return;
            }
            self.asking = None;
            self.focus_to = Some(Focus::Button(team.clone()));
            if go.clicked() {
                self.said = None;
                self.sending = Some((room.to_owned(), asked));
                commands.push(Command::ShareChannel { room: room.to_owned(), team, on });
            }
        });
    }

    /// The answer to what was sent: what it was, and whether the pane is about that channel.
    fn answered(&mut self, room: &str, team: &str, on: bool) -> Option<Choice> {
        let (_, choice) = self.sending.take_if(|(of, sent)| of == room && sent.team == team && sent.on == on)?;
        Some(choice)
    }
}

impl Window {
    /// Whether the person is looking at what sharing `room` came to.
    fn sharing_shows(&self, room: &str) -> bool {
        self.members.drawn && self.members.shows(room) && self.sharing.of.as_deref() == Some(room)
    }

    /// The server did what the person asked.
    pub(crate) fn channel_shared(&mut self, room: &str, team: &str, on: bool) {
        let Some(Choice { name, .. }) = self.sharing.answered(room, team, on) else { return };
        let said = if on { format!("Everyone in {name} is in this channel now.") } else { format!("The channel is no longer shared with {name}.") };
        if self.sharing_shows(room) {
            self.sharing.said = Some((said, false));
        } else {
            self.announce(said);
        }
    }

    /// It was not done, or the app cannot tell: `reason` says which and why.
    pub(crate) fn channel_not_shared(&mut self, room: &str, team: &str, on: bool, reason: String) {
        let ours = self.sharing.answered(room, team, on).is_some();
        if ours && self.sharing_shows(room) {
            self.sharing.said = Some((reason, true));
        } else {
            self.notice = Some(reason);
        }
    }
}
