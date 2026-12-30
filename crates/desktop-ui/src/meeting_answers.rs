//! Whether people come to a meeting (task T570): what the person and the others said, in the week's rows, and a page of the
//! Calendar area on which the person answers and everybody's answer is read.
//!
//! Owns: `Answers` (how it stands for the week's meetings, and the page). Called by: `calendar` and `Window::apply`; `words` and
//! `counts` also by the command line. Calls: `Command::Answers`. What the page shows is what the server told last, so an answer
//! that it refused is not shown as given.

use std::collections::BTreeMap;

use crewcraft_client_core::answers::{Answer, AnswerAct, Answered, Tally};
use crewcraft_proto::meeting::Meeting;
use crewcraft_ui_model::Command;
use egui::{RichText, Ui};

use crate::new_room::part;
use crate::{Action, Window, dated_time, live_label};

#[derive(Default)]
pub(crate) struct Answers {
    /// Whether the server asks people whether they come.
    pub(crate) offered: bool,
    pub(crate) tallies: BTreeMap<u64, Tally>,
    pub(crate) page: Option<Page>,
}

impl Answers {
    /// `You come. 3 yes, 1 no.` for a meeting of the week.
    pub(crate) fn line(&self, meeting: u64) -> Option<String> {
        self.tallies.get(&meeting).map(|tally| {
            let counts = counts(tally);
            format!("{}.{}{counts}", words(tally.mine), if counts.is_empty() { "" } else { " " })
        })
    }
}

pub(crate) struct Page {
    meeting: Meeting,
    /// Everybody in the room with what they said. `None` until the server has answered.
    people: Option<Vec<(String, Option<Answer>)>>,
    /// The room has more people than were listed.
    more: bool,
    /// Why the last thing asked did not work.
    says: Option<String>,
    /// Give the first button the keyboard focus: the page just opened.
    focus: bool,
}

fn act(act: AnswerAct) -> Action {
    Action::Room(Command::Answers { act })
}

/// What somebody said, as they are told it.
pub fn words(mine: Option<Answer>) -> &'static str {
    match mine {
        Some(Answer::Yes) => "You come",
        Some(Answer::Maybe) => "You may come",
        Some(Answer::No) => "You do not come",
        None => "You have not answered",
    }
}

/// `3 yes, 1 no.`, without what nobody said; empty when nobody answered.
pub fn counts(tally: &Tally) -> String {
    let counts = [(tally.yes, "yes"), (tally.maybe, "maybe"), (tally.no, "no")];
    let said: Vec<_> = counts.into_iter().filter(|(count, _)| *count > 0).map(|(count, word)| format!("{count} {word}")).collect();
    if said.is_empty() { String::new() } else { format!("{}.", said.join(", ")) }
}

fn answer_word(answer: Option<Answer>) -> &'static str {
    match answer {
        Some(Answer::Yes) => "Yes",
        Some(Answer::Maybe) => "Maybe",
        Some(Answer::No) => "No",
        None => "No answer",
    }
}

const ANSWERS: [Option<Answer>; 4] = [Some(Answer::Yes), Some(Answer::Maybe), Some(Answer::No), None];

impl Window {
    /// Ask who comes to `meeting` and show it.
    pub(crate) fn open_answers(&mut self, meeting: Meeting) {
        self.ask_following(meeting.id);
        self.actions.push(act(AnswerAct::Of { meeting: meeting.id }));
        self.answers.page = Some(Page { meeting, people: None, more: false, says: None, focus: true });
    }

    /// Close the page: the meeting it was about.
    pub(crate) fn close_answers(&mut self) -> Option<u64> {
        self.answers.page.take().map(|page| page.meeting.id)
    }

    /// The server's answer to `asked`, or why there is none.
    pub(crate) fn answers_told(&mut self, asked: AnswerAct, answer: Result<Answered, String>) {
        let page = self.answers.page.as_mut();
        match (asked, answer) {
            (AnswerAct::Between { .. }, Ok(Answered::Tallies(all))) => self.answers.tallies = all.into_iter().map(|one| (one.meeting, one)).collect(),
            (AnswerAct::Of { .. }, Ok(Answered::People { meeting, people, more })) => {
                if let Some(page) = page.filter(|page| page.meeting.id == meeting) {
                    (page.people, page.more, page.says) = (Some(people), more, None);
                }
            }
            (AnswerAct::Give { .. }, Ok(Answered::Tallies(all))) => {
                let about = match (&all[..], &page) {
                    ([one], Some(page)) if one.meeting == page.meeting.id => page.meeting.title.clone(),
                    ([_], _) => "1 meeting".to_owned(),
                    _ => format!("{} meetings", all.len()),
                };
                self.announcement = all.first().map(|one| format!("{}: {about}.", words(one.mine)));
                if let Some(page) = page {
                    self.actions.push(act(AnswerAct::Of { meeting: page.meeting.id }));
                }
                self.answers.tallies.extend(all.into_iter().map(|one| (one.meeting, one)));
            }
            (AnswerAct::Between { .. }, _) => {}
            (_, Err(why)) => match page {
                Some(page) => page.says = Some(why),
                None => self.notice = Some(why),
            },
            _ => {}
        }
    }

    /// The page. The meeting's id when it was closed.
    pub(crate) fn answers_ui(&mut self, ui: &mut Ui) -> Option<u64> {
        let page = self.answers.page.as_mut()?;
        let meeting = page.meeting.id;
        let (mut close, mut acts) = (false, Vec::new());
        ui.heading(format!("Answers for {}", page.meeting.title));
        let said = |answer: Option<Answer>| page.people.iter().flatten().filter(move |(_, said)| *said == answer).map(|(person, _)| person);
        let says = match (&page.says, &page.people) {
            (Some(why), _) => why.clone(),
            (None, None) => "Reading who comes…".to_owned(),
            (None, Some(_)) => {
                let counts: Vec<_> = ANSWERS.map(|answer| format!("{} {}", said(answer).count(), answer_word(answer).to_lowercase())).into();
                format!("{}.", counts.join(", "))
            }
        };
        live_label(ui, "crewcraft-meeting-answers", RichText::new(says));
        ui.label(format!(
            "{}, {} min, in {}",
            dated_time(self.clock, page.meeting.start_ms),
            page.meeting.duration,
            self.rooms.label(&page.meeting.room)
        ));
        ui.horizontal_wrapped(|ui| {
            let back = ui.button("Back to the calendar");
            if std::mem::take(&mut page.focus) {
                back.request_focus();
            }
            close = back.clicked();
            if page.says.is_some() && ui.button("Read again").clicked() {
                acts.push(AnswerAct::Of { meeting });
            }
        });
        if let Some(people) = &page.people {
            let mine = people.iter().find(|(person, _)| *person == self.email).and_then(|(_, said)| *said);
            let owner = page.meeting.owner == self.email;
            ui.label("Do you come?");
            ui.horizontal_wrapped(|ui| {
                // Whoever called the meeting comes unless they say otherwise, so there is nothing for them to take back.
                for answer in ANSWERS.into_iter().filter(|answer| answer.is_some() || !owner) {
                    if ui.radio(mine == answer, answer_word(answer)).clicked() && mine != answer {
                        acts.push(AnswerAct::Give { meetings: vec![meeting], answer });
                    }
                }
            });
            let after = self.calendar.series.those_after(meeting);
            part(ui, ("crewcraft-answers", "after"), |ui| {
                if !after.is_empty() && mine.is_some() && ui.button(format!("Say the same for the {} after it", after.len())).clicked() {
                    acts.push(AnswerAct::Give { meetings: after, answer: mine });
                }
            });
            ui.label("If it is moved to another time, everybody is asked again.");
            for answer in ANSWERS {
                let mut those = said(answer).peekable();
                if those.peek().is_none() {
                    continue;
                }
                ui.add_space(6.0);
                ui.label(RichText::new(answer_word(answer)).strong());
                for person in those {
                    let you = if *person == self.email { " (you)" } else { "" };
                    let called = if *person == page.meeting.owner { ", who called the meeting" } else { "" };
                    ui.label(format!("{person}{you}{called}"));
                }
            }
            if page.more {
                ui.label("The room has more people than can be listed here.");
            }
        }
        self.actions.extend(acts.into_iter().map(act));
        if close { self.close_answers() } else { None }
    }
}
