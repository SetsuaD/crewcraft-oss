//! The Files area over all files of a person's rooms (task T493): page after page, by kind, in one room, or those whose
//! name, room or sender has the words.
//!
//! Owns: the page and what it lists. Called by `lib.rs`, which opens the area (`Window::files_view`), draws the page and
//! passes the server's answers on. With a server without it `lib.rs` shows the one list it answers `Command::ListFiles`
//! with.

use crewcraft_client_core::file_pages::{Ask, Kind, PagedFile};
use crewcraft_ui_model::Command;
use egui::{Button, Key, RichText, Role, ScrollArea, TextEdit, Ui, WidgetInfo, vec2};

use crate::{Action, MAX_SEARCH_BYTES, TOUCH_TARGET, Window, author_text, live_label, short_size, shown_time};

#[derive(Default)]
pub(crate) struct FilesPage {
    /// Whether the server lists files page after page.
    pub(crate) offered: bool,
    /// What the box says; `ask` has what was last looked for.
    text: String,
    ask: Ask,
    files: Vec<PagedFile>,
    /// The first page came.
    read: bool,
    /// There are files after these.
    more: bool,
    /// Older files were asked for, and whether the keyboard was on the button that did.
    asked: Option<bool>,
    /// Why they could not be read.
    failed: Option<String>,
    /// The file that gets the focus: the first of the older ones that came.
    focus: Option<usize>,
}

/// What a person does with a file of the list.
enum Pick {
    Save(usize),
    Show(usize),
}

impl Window {
    /// Ask for the first page of `ask`.
    pub(crate) fn find_files(&mut self, ask: Ask) {
        let text = std::mem::take(&mut self.files_page.text);
        self.files_page = FilesPage { offered: true, text, ask, ..FilesPage::default() };
        self.ask_files();
    }

    /// The area as it opens: all files.
    pub(crate) fn open_files_page(&mut self) {
        self.files_page.text.clear();
        self.find_files(Ask::default());
    }

    fn ask_files(&mut self) {
        self.actions.push(Action::Room(Command::FindFiles(self.files_page.ask.clone())));
    }

    /// An answer; one to an earlier question is not shown.
    pub(crate) fn paged_files(&mut self, ask: &Ask, answer: Result<(Vec<PagedFile>, bool), String>) {
        let page = &mut self.files_page;
        if *ask != page.ask {
            return;
        }
        let by_keyboard = page.asked.take();
        match answer {
            Ok((files, more)) => {
                page.focus = (by_keyboard == Some(true)).then_some(page.files.len());
                page.files.extend(files);
                (page.read, page.more, page.failed) = (true, more, None);
            }
            Err(why) => page.failed = Some(why),
        }
    }

    pub(crate) fn files_page_ui(&mut self, ui: &mut Ui, phone: bool) {
        egui::Panel::top("crewcraft-files-page-header").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("Files");
                if ui.button("Refresh files").clicked() {
                    self.find_files(Ask { after: None, ..self.files_page.ask.clone() });
                }
                // Storage use against the quota (T332b).
                if let Some((used, quota)) = self.storage {
                    ui.weak(format!("Storage: {} of {}", short_size(used), short_size(quota)));
                }
            });
            self.files_box(ui);
            ui.horizontal_wrapped(|ui| self.files_choices(ui));
        });
        let mut pick = None;
        egui::CentralPanel::default_margins().show(ui, |ui| self.files_list(ui, phone, &mut pick));
        let file = |index: usize| self.files_page.files.get(index).cloned();
        match pick {
            Some(Pick::Save(index)) => {
                if let Some(PagedFile { file, size, name, .. }) = file(index) {
                    self.actions.push(Action::Room(Command::Save { file, size, name, to: None }));
                }
            }
            Some(Pick::Show(index)) => {
                if let Some(message) = file(index).map(|file| file.place.message) {
                    self.open_message(&message.room, message.cursor);
                }
            }
            None => {}
        }
    }

    fn files_box(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let label = ui.label("Search files");
            let width = (ui.available_width() - 80.0).clamp(80.0, 320.0);
            let hint = "File, room or person";
            let words = ui.add(TextEdit::singleline(&mut self.files_page.text).hint_text(hint).desired_width(width)).labelled_by(label.id);
            let enter = words.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            let text = self.files_page.text.trim();
            let button = ui.button("Search");
            button.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Search in files"));
            if (button.clicked() || enter) && text.len() <= MAX_SEARCH_BYTES {
                let ask = Ask { text: text.to_owned(), after: None, ..self.files_page.ask.clone() };
                self.find_files(ask);
            }
        });
    }

    /// Which files, and of which rooms. Another choice asks again.
    fn files_choices(&mut self, ui: &mut Ui) {
        let now = &self.files_page.ask;
        let mut chosen = None;
        for (label, kind) in [("All files", Kind::All), ("Images", Kind::Images), ("Documents", Kind::Documents)] {
            let button = ui.add(Button::selectable(now.kind == kind, label).min_size(vec2(0.0, TOUCH_TARGET)));
            if button.clicked() && now.kind != kind {
                chosen = Some(Ask { kind, after: None, ..now.clone() });
            }
        }
        if let Some(room) = now.room.as_deref().or(self.rooms.selected()) {
            let only = now.room.is_some();
            let button = ui.add(Button::selectable(only, format!("Only in {}", self.label(room))).truncate().min_size(vec2(0.0, TOUCH_TARGET)));
            if button.clicked() {
                chosen = Some(Ask { room: (!only).then(|| room.to_owned()), after: None, ..now.clone() });
            }
        }
        if let Some(ask) = chosen {
            self.find_files(ask);
        }
    }

    fn files_list(&mut self, ui: &mut Ui, phone: bool, pick: &mut Option<Pick>) {
        let page = &self.files_page;
        let says = match (&page.failed, page.files.len()) {
            (Some(why), _) => why.clone(),
            (None, _) if !page.read => "Loading files...".to_owned(),
            (None, 0) if page.ask == Ask::default() => "No files in your rooms yet.".to_owned(),
            (None, 0) => "No files match.".to_owned(),
            (None, 1) => "1 file.".to_owned(),
            (None, count) if page.more => format!("The newest {count} files."),
            (None, count) => format!("{count} files."),
        };
        live_label(ui, "crewcraft-files-says", RichText::new(says));
        let again = page.failed.is_some() && ui.add(Button::new("Try again").min_size(vec2(0.0, TOUCH_TARGET))).clicked();
        let focus = self.files_page.focus.take();
        let mut older = None;
        ScrollArea::vertical().id_salt("crewcraft-files-page").auto_shrink(false).show(ui, |ui| {
            for (index, file) in self.files_page.files.iter().enumerate() {
                let message = &file.place.message;
                let who = if file.sender.is_empty() { String::new() } else { format!("{} ", author_text(&file.sender)) };
                let archive = if self.archived.contains(&message.room) { " (archive)" } else { "" };
                let when = if message.sent_ms == 0 { String::new() } else { format!(", {}", shown_time(self.clock, message.sent_ms)) };
                let name = format!("{} ({})", file.name, short_size(file.size));
                let from = format!("{who}in {}{archive}{when}", self.label(&message.room));
                let mut buttons = |ui: &mut Ui| {
                    for (says, named, what) in [
                        ("Save", format!("Save {}", file.name), Pick::Save(index)),
                        ("Show message", format!("Show message with {}", file.name), Pick::Show(index)),
                    ] {
                        let button = ui.button(says);
                        button.widget_info(|| WidgetInfo::labeled(Role::Button, true, &named));
                        if focus == Some(index) && matches!(what, Pick::Save(_)) {
                            button.request_focus();
                        }
                        if button.gained_focus() {
                            button.scroll_to_me(None);
                        }
                        if button.clicked() {
                            *pick = Some(what);
                        }
                    }
                };
                let words = |ui: &mut Ui| {
                    ui.add(egui::Label::new(name).wrap());
                    ui.add(egui::Label::new(RichText::new(from).weak()).wrap());
                };
                if phone {
                    words(ui);
                    ui.horizontal(buttons);
                } else {
                    ui.horizontal(|ui| {
                        buttons(ui);
                        ui.vertical(words);
                    });
                }
                ui.add_space(6.0);
            }
            if self.files_page.more {
                let asked = self.files_page.asked.is_some();
                let button = ui.add_enabled(!asked, Button::new("Show older files").min_size(vec2(0.0, TOUCH_TARGET)));
                if button.gained_focus() {
                    button.scroll_to_me(None);
                }
                older = button.clicked().then(|| button.has_focus());
            }
        });
        if let Some(by_keyboard) = older {
            self.files_page.asked = Some(by_keyboard);
            self.files_page.ask.after = self.files_page.files.last().map(|file| file.place.clone());
        }
        if older.is_some() || again {
            self.files_page.failed = None;
            self.ask_files();
        }
    }
}
