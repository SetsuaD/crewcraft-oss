//! What a message said before it was edited (T479).
//!
//! Owns: the dialog with a message's earlier versions, newest first. Called by `lib.rs`, whose button under a selected
//! message opens it. The words are drawn by `rich_text`, as in the message.

use std::ops::Range;

use crewcraft_client_core::versions::EarlierVersion;
use crewcraft_ui_model::Command;
use egui::{Align2, Frame, Id, Key, Label, Margin, RichText, ScrollArea, Sense, Ui, vec2};

use crate::rich_text::{Did, is_plain, words_of, words_ui};
use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, live_label, shown_time};

const NOBODY_NAMED: &[Range<usize>] = &[];

#[derive(Default)]
pub(crate) struct Versions {
    /// Whether the server tells them.
    pub(crate) offered: bool,
    pub(crate) open: bool,
    /// The message they are of.
    of: (String, u64),
    /// The versions, newest first, and whether there are older ones; or why there are none. `None` until the answer is here.
    answer: Option<Result<(Vec<EarlierVersion>, bool), String>>,
    /// The button that opened the dialog.
    opener: Option<Id>,
    /// Done gets the focus when the dialog opens.
    focus_done: bool,
}

impl Versions {
    pub(crate) fn told(&mut self, room: String, target: u64, answer: Result<(Vec<EarlierVersion>, bool), String>) {
        // An answer about a message that was asked about before this one is of no use.
        if self.open && self.of == (room, target) {
            self.answer = Some(answer);
        }
    }
}

impl Window {
    pub(crate) fn open_versions(&mut self, room: &str, target: u64, opener: Id) {
        let offered = self.versions.offered;
        self.versions = Versions { offered, open: true, of: (room.to_owned(), target), answer: None, opener: Some(opener), focus_done: true };
        self.actions.push(Action::Room(Command::ListVersions { room: room.to_owned(), target }));
    }

    /// The dialog, over whatever the window shows. Esc closes it.
    pub(crate) fn versions_ui(&mut self, ui: &mut Ui) {
        if !self.versions.open {
            return;
        }
        let clock = self.clock;
        let form = &mut self.versions;
        let mut opened = None;
        let mut close = false;
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-versions");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(520.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            ui.heading("Earlier versions");
            let says = match &form.answer {
                None => "Reading them…",
                Some(Err(why)) => why,
                Some(Ok((versions, _))) if versions.is_empty() => "There are none.",
                Some(Ok(_)) => "What this message said before each edit, the newest first.",
            };
            live_label(ui, "crewcraft-versions-says", RichText::new(says));
            if let Some(Ok((versions, older))) = &form.answer {
                let height = (screen.y - 170.0).max(80.0);
                let list = ScrollArea::vertical().id_salt("versions").max_height(height).min_scrolled_height(height).auto_shrink([false, true]);
                list.show(ui, |ui| {
                    for (index, version) in versions.iter().enumerate() {
                        ui.push_id(index, |ui| {
                            ui.add_space(6.0);
                            ui.weak(version.until_ms.map_or("Earlier".to_owned(), |ms| format!("Until {}", shown_time(clock, ms))));
                            if let Some(address) = version_ui(ui, &version.html) {
                                opened = Some(address);
                            }
                        });
                    }
                    if *older {
                        ui.add_space(6.0);
                        ui.label("It was edited more often. The versions before these are not shown.");
                    }
                });
            }
            ui.add_space(8.0);
            let done = ui.button("Done");
            if std::mem::take(&mut form.focus_done) {
                done.request_focus();
            }
            close = done.clicked();
        });
        if let Some(address) = opened {
            // A place in CrewCraft (T498) opens behind the dialog, which goes and gives the keyboard to nobody.
            let place = address.starts_with(crewcraft_enroll::place_link::PREFIX);
            self.follow_link(address);
            if place {
                self.versions = Versions { offered: self.versions.offered, ..Versions::default() };
                return;
            }
        }
        if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            let opener = self.versions.opener.take();
            self.versions = Versions { offered: self.versions.offered, ..Versions::default() };
            self.give_focus_back(opener);
        }
    }
}

/// One version's words, which Tab reaches so that the list scrolls by keyboard; the address of a link in them that was
/// pressed.
fn version_ui(ui: &mut Ui, html: &str) -> Option<String> {
    let fill = ui.visuals().faint_bg_color;
    let words = words_of(ui, html);
    let frame = Frame::new().fill(fill).corner_radius(ui.visuals().window_corner_radius).inner_margin(Margin::symmetric(10, 6));
    let drawn = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        if is_plain(&words, NOBODY_NAMED) {
            (ui.add(Label::new(&words.text).wrap().sense(Sense::focusable_noninteractive())), None)
        } else {
            words_ui(ui, &words, NOBODY_NAMED, fill)
        }
    });
    let (response, did) = drawn.inner;
    if response.gained_focus() {
        drawn.response.scroll_to_me(None);
    }
    if let Some(Did::Opened(address)) = did { Some(address) } else { None }
}
