//! The server's stickers in the window (task T641).
//!
//! Owns: the Stickers button by the composer and its dialog, where a sticker is found, put on the next message or taken away;
//! and the dialog that makes one from a picture in a message. Called by the composer, the message actions and `go_to`.
//!
//! Only the pictures that can be seen are asked for, and they are let go with the dialog. A sticker that moves does so only
//! while the pointer or the keyboard is on it, so that a page of them is neither restless nor much work.

use std::collections::HashSet;

use crewcraft_client_core::stickers::{MAX_STICKER, MAX_STICKER_NAME, Sticker, name_of};
use crewcraft_proto::push::MAX_ATTACHMENTS;
use crewcraft_ui_model::Command;
use crewcraft_ui_model::library;
use crewcraft_ui_model::stickers::{Ask, News};
use egui::{Align2, Button, Id, Key, Label, Rect, RichText, Role, ScrollArea, Sense, Ui, WidgetInfo, vec2};

use crate::{
    Action, FileChip, PHONE_MAX_WIDTH, Preview, Return, Window, entered, focus_if, form_field, list_height, live_label, moving, one_line,
    previewable, scrolled, touch_sized,
};

/// How large one is shown, with its name.
const CELL: egui::Vec2 = vec2(108.0, 126.0);
const PICTURE: f32 = 92.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Find,
    /// The button that begins taking some away.
    Change,
    /// The answer that keeps the one that was pressed.
    Keep,
    Sticker([u8; 16]),
}

/// The dialog with all of them.
struct Picker {
    room: String,
    find: String,
    /// Pressing one takes it away.
    removing: bool,
    /// The one that is to be taken away, once the person says so again.
    sure: Option<Sticker>,
    says: String,
    focus: Option<Focus>,
}

/// The dialog that makes one.
struct Adding {
    chip: FileChip,
    /// The message to go back to.
    cursor: u64,
    name: String,
    sent: bool,
    says: String,
    focus: bool,
}

#[derive(Default)]
pub(crate) struct Stickers {
    pub(crate) offered: bool,
    /// The button was pressed.
    asked: bool,
    picker: Option<Picker>,
    adding: Option<Adding>,
    all: Option<Vec<Sticker>>,
}

/// Whether the picture `chip` can become a sticker.
pub(crate) fn can_be(chip: &FileChip) -> bool {
    previewable(chip) && chip.size <= MAX_STICKER
}

/// A name to begin with: that of the file, without its ending.
fn first_name(file: &str) -> String {
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let mut name: String = stem.chars().map(|c| if name_of(&format!("a{c}")).is_some() { c } else { ' ' }).collect();
    while name.len() > MAX_STICKER_NAME {
        name.pop();
    }
    name.trim().to_owned()
}

impl Stickers {
    pub(crate) fn dialog_open(&self) -> bool {
        self.picker.is_some() || self.adding.is_some()
    }

    pub(crate) fn button_ui(&mut self, ui: &mut Ui, focus_to: &mut Option<Return>) {
        if !self.offered {
            return;
        }
        let button = ui.button("Stickers");
        focus_if(focus_to, Return::Stickers, &button);
        self.asked |= button.clicked();
        if button.gained_focus() {
            button.scroll_to_me(None);
        }
    }
}

fn ask(ask: Ask) -> Action {
    Action::Room(Command::Stickers(ask))
}

impl Window {
    pub(crate) fn stickers_told(&mut self, news: News) {
        match news {
            News::Offered(offered) => self.stickers.offered = offered,
            News::All(answer) => {
                let said = match answer {
                    Ok(all) => {
                        self.stickers.all = Some(all);
                        return;
                    }
                    Err(why) => why,
                };
                if let Some(picker) = &mut self.stickers.picker {
                    picker.says = said;
                }
            }
            News::Added(answer) => {
                let Some(adding) = self.stickers.adding.as_mut().filter(|adding| adding.sent) else { return };
                match answer {
                    Ok(()) => {
                        let said = format!("{} is a sticker now.", adding.name.trim());
                        self.focus_to = Some(Return::Message(adding.cursor));
                        self.stickers.adding = None;
                        self.announce(said);
                    }
                    Err(why) => (adding.sent, adding.says, adding.focus) = (false, why, true),
                }
            }
            News::Removed(answer) => {
                if let Some(picker) = &mut self.stickers.picker {
                    picker.says = answer.map_or_else(|why| why, |()| "It is not a sticker any more.".to_owned());
                }
            }
        }
    }

    /// Show the stickers, for the next message in the open room.
    pub(crate) fn open_stickers(&mut self) {
        let Some(room) = self.rooms.selected().filter(|room| self.stickers.offered && self.takes_posts(room)) else { return };
        let picker =
            Picker { room: room.to_owned(), find: String::new(), removing: false, sure: None, says: String::new(), focus: Some(Focus::Find) };
        self.stickers.picker = Some(picker);
        self.actions.push(ask(Ask::List));
    }

    pub(crate) fn name_sticker(&mut self, chip: FileChip, cursor: u64) {
        let name = first_name(&chip.name);
        self.stickers.adding = Some(Adding { chip, cursor, name, sent: false, says: String::new(), focus: true });
    }

    /// Put `sticker` on the next message in `room`.
    fn attach_sticker(&mut self, room: String, sticker: &Sticker) {
        self.phone_files.adding(room.clone(), 1);
        let (file, name, size) = (sticker.file, sticker.file_name(), sticker.size.into());
        self.actions.push(Action::Room(Command::Library(library::Ask::Attach { room, file, name, size })));
        self.focus_to = Some(Return::Composer);
        self.announce(format!("{} is on your message. Send it when you are ready.", sticker.name));
    }

    /// The pictures are asked for again when the dialog opens again.
    fn close_stickers(&mut self) {
        self.stickers.picker = None;
        for sticker in self.stickers.all.take().into_iter().flatten() {
            self.previews.remove(&sticker.file);
            self.moving.forget(&sticker.file);
        }
    }

    /// The dialogs, over whatever the window shows. Esc closes one.
    pub(crate) fn stickers_ui(&mut self, ui: &mut Ui) {
        if std::mem::take(&mut self.stickers.asked) {
            self.open_stickers();
        }
        self.sticker_name_ui(ui);
        let Some(mut picker) = self.stickers.picker.take() else { return };
        let all = self.stickers.all.take();
        let (mut close, mut chosen, mut wanted) = (false, None, Vec::new());
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-stickers");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(600.0));
            touch_sized(ui);
            scrolled(ui, |ui| {
                ui.heading("Stickers");
                ui.horizontal_wrapped(|ui| {
                    let label = ui.label("Find");
                    let width = if screen.x < PHONE_MAX_WIDTH { ui.available_width() } else { 260.0 };
                    let field = ui.add(one_line(&mut picker.find).desired_width(width)).labelled_by(label.id);
                    focus_if(&mut picker.focus, Focus::Find, &field);
                });
                let height = list_height(ui, if picker.sure.is_some() { 380.0 } else { 260.0 });
                let list = ScrollArea::vertical().id_salt("stickers").max_height(height).min_scrolled_height(height).auto_shrink([false, true]);
                list.show(ui, |ui| match &all {
                    None if picker.says.is_empty() => {
                        ui.label("Loading stickers...");
                    }
                    None => {}
                    Some(all) => (chosen, wanted) = self.stickers_grid(ui, all, &mut picker),
                });
                if let Some(sticker) = picker.sure.clone() {
                    ui.add(Label::new(format!("Take {} away for everybody? Messages that have it keep it.", sticker.name)).wrap());
                    ui.horizontal_wrapped(|ui| {
                        let keep = ui.button("Keep it");
                        focus_if(&mut picker.focus, Focus::Keep, &keep);
                        let away = ui.button("Take it away").clicked();
                        if away {
                            picker.says.clear();
                            self.actions.push(ask(Ask::Remove { file: sticker.file }));
                        }
                        if away || keep.clicked() {
                            picker.focus = Some(if away { Focus::Change } else { Focus::Sticker(sticker.file) });
                            picker.sure = None;
                        }
                    });
                }
                live_label(ui, "crewcraft-stickers-say", RichText::new(&picker.says));
                ui.horizontal_wrapped(|ui| {
                    if all.iter().flatten().any(|sticker| sticker.may_remove) || picker.removing {
                        let change = ui.button(if picker.removing { "Stop taking away" } else { "Take some away" });
                        focus_if(&mut picker.focus, Focus::Change, &change);
                        if change.clicked() {
                            (picker.removing, picker.sure) = (!picker.removing, None);
                            picker.says = if picker.removing { "Choose the one to take away.".to_owned() } else { String::new() };
                        }
                    }
                    close = ui.button("Close").clicked();
                });
            });
        });
        for (file, size) in wanted {
            self.previews.insert(file, Preview::Requested);
            self.actions.push(Action::Room(Command::Preview { file, size }));
        }
        self.stickers.all = all;
        let room = picker.room.clone();
        if let Some(sticker) = chosen {
            if picker.removing {
                picker.says.clear();
                (picker.sure, picker.focus) = (Some(sticker), Some(Focus::Keep));
            } else if self.pending_files(&room).len() + self.phone_files.adding_to(&room) >= MAX_ATTACHMENTS {
                picker.says = format!("Your message has {MAX_ATTACHMENTS} files already. Send it first.");
            } else {
                self.close_stickers();
                return self.attach_sticker(room, &sticker);
            }
        }
        if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            self.focus_to = Some(Return::Stickers);
            return self.close_stickers();
        }
        self.stickers.picker = Some(picker);
    }

    /// Those that fit what is looked for: the one that was pressed, and the pictures that are to be asked for.
    fn stickers_grid(&self, ui: &mut Ui, all: &[Sticker], picker: &mut Picker) -> (Option<Sticker>, Vec<([u8; 16], u64)>) {
        let words = picker.find.trim().to_lowercase();
        let found: Vec<&Sticker> = all.iter().filter(|sticker| sticker.name.to_lowercase().contains(&words)).collect();
        if found.is_empty() {
            let none = "There are none yet. To make one, select a message with a picture, and then Make a sticker.";
            ui.add(Label::new(if all.is_empty() { none } else { "No sticker is called that." }).wrap());
        }
        let (mut chosen, mut wanted) = (None, Vec::new());
        ui.horizontal_wrapped(|ui| {
            for sticker in found {
                let can = !picker.removing || sticker.may_remove;
                let (rect, _) = ui.allocate_exact_size(CELL, Sense::hover());
                // Its place in the list may change; the keyboard stays on the sticker.
                let sense = if can { Sense::click() } else { Sense::hover() };
                let button = ui.interact(rect, Id::unique(("sticker", sticker.file)), sense);
                let said = if picker.removing { format!("{}, take away", sticker.name) } else { sticker.name.clone() };
                button.widget_info(|| WidgetInfo::labeled(Role::Button, can, &said));
                focus_if(&mut picker.focus, Focus::Sticker(sticker.file), &button);
                if button.gained_focus() {
                    button.scroll_to_me(None);
                }
                if button.clicked() {
                    chosen = Some(sticker.clone());
                }
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                self.sticker_ui(ui, rect, sticker, &button, can);
                if !self.previews.contains_key(&sticker.file) {
                    wanted.push((sticker.file, sticker.size.into()));
                }
                button.on_hover_text(format!("{}, added by {}", sticker.name, sticker.by));
            }
        });
        (chosen, wanted)
    }

    fn sticker_ui(&self, ui: &Ui, rect: Rect, sticker: &Sticker, button: &egui::Response, can: bool) {
        let look = if can { *ui.style().interact(button) } else { ui.visuals().widgets.noninteractive };
        if button.hovered() || button.has_focus() {
            ui.painter().rect(rect, look.corner_radius, look.weak_bg_fill, look.bg_stroke, egui::StrokeKind::Inside);
            moving::drawn(ui, sticker.file);
        }
        let place = Rect::from_center_size(rect.center_top() + vec2(0.0, 6.0 + PICTURE / 2.0), vec2(PICTURE, PICTURE));
        match self.previews.get(&sticker.file) {
            Some(Preview::Shown(texture)) => {
                let size = texture.resolution_vec2();
                let fits = size * (PICTURE / size.max_elem()).min(1.0);
                let tint = egui::Color32::WHITE.gamma_multiply(if can { 1.0 } else { 0.4 });
                egui::Image::new(texture).tint(tint).paint_at(ui, Rect::from_center_size(place.center(), fits));
            }
            Some(Preview::Failed) => {
                ui.painter().text(place.center(), Align2::CENTER_CENTER, "No picture", egui::TextStyle::Small.resolve(ui.style()), look.text_color());
            }
            _ => {}
        }
        let font = egui::TextStyle::Small.resolve(ui.style());
        let mut line = egui::text::LayoutJob::simple_singleline(sticker.name.clone(), font, look.text_color());
        line.wrap = egui::text::TextWrapping::truncate_at_width(CELL.x - 8.0);
        let line = ui.painter().layout_job(line);
        let at = egui::pos2(rect.center().x - line.size().x / 2.0, rect.bottom() - 4.0 - line.size().y);
        ui.painter().galley(at, line, look.text_color());
    }

    /// The dialog that makes a sticker from a picture.
    fn sticker_name_ui(&mut self, ui: &mut Ui) {
        let Some(adding) = &mut self.stickers.adding else { return };
        let (mut add, mut close) = (false, false);
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-new-sticker");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(420.0));
            touch_sized(ui);
            scrolled(ui, |ui| {
                ui.heading("Make a sticker");
                ui.add(Label::new(format!("Everybody on this server can see {} then, and put it in messages.", adding.chip.name)).wrap());
                let label = ui.label("Name");
                let field = form_field(ui, one_line(&mut adding.name).char_limit(MAX_STICKER_NAME)).labelled_by(label.id);
                if std::mem::take(&mut adding.focus) {
                    field.request_focus();
                }
                add = entered(ui, &[field], !adding.sent);
                live_label(ui, "crewcraft-new-sticker-says", RichText::new(&adding.says).color(ui.visuals().warn_fg_color));
                ui.horizontal_wrapped(|ui| {
                    add |= ui.add_enabled(!adding.sent, Button::new("Make it")).clicked();
                    close = ui.button("Cancel").clicked();
                });
            });
        });
        if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            self.focus_to = Some(Return::Message(adding.cursor));
            self.stickers.adding = None;
        } else if add {
            match name_of(&adding.name) {
                Some(name) => {
                    let add = Ask::Add { file: adding.chip.file, name: name.to_owned() };
                    (adding.sent, adding.says) = (true, String::new());
                    self.actions.push(ask(add));
                }
                None => {
                    adding.says = "Write a name without / \\ : * ? \" < > |, and not too long.".to_owned();
                    adding.focus = true;
                }
            }
        }
    }

    /// The stickers whose picture was asked for, for tests.
    pub fn sticker_pictures(&self) -> HashSet<[u8; 16]> {
        let all = self.stickers.all.iter().flatten();
        all.map(|sticker| sticker.file).filter(|file| self.previews.contains_key(file)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sticker_is_named_after_its_file_at_first() {
        assert_eq!(first_name("party.gif"), "party");
        assert_eq!(first_name("Well done?.v2.png"), "Well done .v2");
        assert_eq!(first_name(".gif"), "");
        let long = first_name(&"é".repeat(200));
        assert!(name_of(&long).is_some() && long.len() > MAX_STICKER_NAME - 2);
    }
}
