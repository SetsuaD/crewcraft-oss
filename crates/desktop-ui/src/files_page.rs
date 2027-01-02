//! The Files area over all files of a person's rooms (task T493): page after page, by kind, in one room, or those whose
//! name, room or sender has the words; or over the documents in the libraries of those rooms (task T546).
//!
//! Owns: the page and what it lists. Called by `lib.rs`, which opens the area (`Window::files_view`), draws the page and
//! passes the server's answers on. With a server without it `lib.rs` shows the one list it answers `Command::ListFiles`
//! with.

use crewcraft_client_core::file_pages::{Ask, Kind, PagedFile};
use crewcraft_client_core::library::{Find, FoundDocument, Spot, TOP};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::library::Ask as LibraryAsk;
use egui::{Button, Key, RichText, Role, ScrollArea, Ui, WidgetInfo, vec2};

use crate::{Action, FileChip, MAX_SEARCH_BYTES, TOUCH_TARGET, Window, author_text, live_label, short_size, shown_time, viewer};

#[derive(Default)]
pub(crate) struct FilesPage {
    /// Whether the server lists files page after page.
    pub(crate) offered: bool,
    /// What the box says; `ask` has what was last looked for.
    text: String,
    ask: Ask,
    files: Vec<PagedFile>,
    /// Documents of the libraries are listed instead: `ask` says which, but for `after`.
    libraries: bool,
    after: Option<Spot>,
    documents: Vec<FoundDocument>,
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
    /// Look at this picture (T644).
    View([u8; 16]),
    Show(usize),
}

/// How a file is listed.
struct Row {
    file: [u8; 16],
    size: u64,
    name: String,
    /// Where it is, whose, and since when.
    from: String,
}

impl FilesPage {
    fn count(&self) -> usize {
        if self.libraries { self.documents.len() } else { self.files.len() }
    }

    /// What is asked of the libraries.
    fn find(&self) -> Find {
        Find { text: self.ask.text.clone(), kind: self.ask.kind, room: self.ask.room.clone(), after: self.after.clone() }
    }

    /// An answer came: the first of what was added gets the focus when the keyboard asked for it.
    fn answered(&mut self, answer: Result<bool, String>, had: usize) {
        let by_keyboard = self.asked.take();
        match answer {
            Ok(more) => {
                self.focus = (by_keyboard == Some(true)).then_some(had);
                (self.read, self.more, self.failed) = (true, more, None);
            }
            Err(why) => self.failed = Some(why),
        }
    }
}

impl Window {
    /// Ask for the first page of `ask`.
    pub(crate) fn find_files(&mut self, ask: Ask) {
        let (text, libraries) = (std::mem::take(&mut self.files_page.text), self.files_page.libraries);
        self.files_page = FilesPage { offered: true, text, ask, libraries, ..FilesPage::default() };
        self.ask_files();
    }

    /// The area as it opens: all files of messages.
    pub(crate) fn open_files_page(&mut self) {
        self.files_page.libraries = false;
        self.files_page.text.clear();
        self.find_files(Ask::default());
    }

    fn ask_files(&mut self) {
        let page = &self.files_page;
        let ask = if page.libraries { Command::Library(LibraryAsk::Find(page.find())) } else { Command::FindFiles(page.ask.clone()) };
        self.actions.push(Action::Room(ask));
    }

    /// An answer; one to an earlier question is not shown.
    pub(crate) fn paged_files(&mut self, ask: &Ask, answer: Result<(Vec<PagedFile>, bool), String>) {
        let page = &mut self.files_page;
        if page.libraries || *ask != page.ask {
            return;
        }
        let had = page.count();
        let answer = answer.map(|(files, more)| {
            page.files.extend(files);
            more
        });
        page.answered(answer, had);
    }

    /// The same for documents of the libraries.
    pub(crate) fn found_documents(&mut self, ask: &Find, answer: Result<(Vec<FoundDocument>, bool), String>) {
        let page = &mut self.files_page;
        if !page.libraries || *ask != page.find() {
            return;
        }
        let had = page.count();
        let answer = answer.map(|(documents, more)| {
            page.documents.extend(documents);
            more
        });
        page.answered(answer, had);
    }

    pub(crate) fn files_page_ui(&mut self, ui: &mut Ui, phone: bool) {
        egui::Panel::top("crewcraft-files-page-header").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("Files");
                let again = ui.button("Refresh files");
                crate::focus_if(&mut self.focus_to, crate::Return::Area, &again);
                if again.clicked() {
                    self.find_files(Ask { after: None, ..self.files_page.ask.clone() });
                }
                // Storage use against the quota (T332b).
                if let Some((used, quota)) = self.storage {
                    ui.weak(format!("Storage: {} of {}", short_size(used), short_size(quota)));
                }
            });
            if self.library.offered {
                ui.horizontal_wrapped(|ui| self.files_places(ui));
            }
            self.files_box(ui);
            ui.horizontal_wrapped(|ui| self.files_choices(ui));
        });
        let mut pick = None;
        egui::CentralPanel::default_margins().show(ui, |ui| self.files_list(ui, phone, &mut pick));
        match pick {
            Some(Pick::Save(index)) => {
                if let Some(Row { file, size, name, .. }) = self.file_row(index) {
                    self.actions.push(Action::Room(Command::Save { file, size, name, to: None }));
                }
            }
            Some(Pick::View(file)) => {
                let rows: Vec<Row> = (0..self.files_page.count()).filter_map(|index| self.file_row(index)).collect();
                self.look_at(rows.into_iter().map(|Row { file, size, name, .. }| FileChip { file, size, name }), file);
            }
            Some(Pick::Show(index)) if self.files_page.libraries => {
                if let Some(FoundDocument { room, path, entry }) = self.files_page.documents.get(index).cloned() {
                    self.show_in_library(&room, path.last().map_or(TOP, |(folder, _)| *folder), entry.entry);
                }
            }
            Some(Pick::Show(index)) => {
                if let Some(message) = self.files_page.files.get(index).map(|file| file.place.message.clone()) {
                    self.open_message(&message.room, message.cursor);
                }
            }
            None => {}
        }
    }

    fn file_row(&self, index: usize) -> Option<Row> {
        if self.files_page.libraries {
            let FoundDocument { room, path, entry } = self.files_page.documents.get(index)?;
            let document = entry.document?;
            let folders: String = path.iter().map(|(_, name)| format!(" / {name}")).collect();
            let from = format!(
                "in {}{folders}, version {}, {}, {}",
                self.library_name(room),
                document.version,
                author_text(&entry.by),
                shown_time(self.clock, entry.at_ms)
            );
            return Some(Row { file: document.file, size: document.size, name: entry.name.clone(), from });
        }
        let PagedFile { place, file, sender, name, size } = self.files_page.files.get(index)?;
        let message = &place.message;
        let who = if sender.is_empty() { String::new() } else { format!("{} ", author_text(sender)) };
        let archive = if self.archived.contains(&message.room) { " (archive)" } else { "" };
        let when = if message.sent_ms == 0 { String::new() } else { format!(", {}", shown_time(self.clock, message.sent_ms)) };
        Some(Row { file: *file, size: *size, name: name.clone(), from: format!("{who}in {}{archive}{when}", self.label(&message.room)) })
    }

    /// Whether files of messages or documents of libraries are listed.
    fn files_places(&mut self, ui: &mut Ui) {
        for (label, libraries) in [("In messages", false), ("In libraries", true)] {
            let button = ui.add(Button::selectable(self.files_page.libraries == libraries, label).min_size(vec2(0.0, TOUCH_TARGET)));
            if button.clicked() && self.files_page.libraries != libraries {
                self.files_page.libraries = libraries;
                self.find_files(Ask { after: None, ..self.files_page.ask.clone() });
            }
        }
    }

    fn files_box(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let label = ui.label("Search files");
            let width = (ui.available_width() - 80.0).clamp(80.0, 320.0);
            let hint = if self.files_page.libraries { "File, folder, room or person" } else { "File, room or person" };
            let words = ui.add(crate::one_line(&mut self.files_page.text).hint_text(hint).desired_width(width)).labelled_by(label.id);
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
        let says = match (&page.failed, page.count()) {
            (Some(why), _) => why.clone(),
            (None, _) if !page.read => "Loading files...".to_owned(),
            (None, 0) if page.ask == Ask::default() && page.libraries => "No files in your libraries yet.".to_owned(),
            (None, 0) if page.ask == Ask::default() => "No files in your rooms yet.".to_owned(),
            (None, 0) => "No files match.".to_owned(),
            (None, 1) => "1 file.".to_owned(),
            (None, count) if page.more => format!("The newest {count} files."),
            (None, count) => format!("{count} files."),
        };
        live_label(ui, "crewcraft-files-says", RichText::new(says));
        let again = page.failed.is_some() && ui.add(Button::new("Try again").min_size(vec2(0.0, TOUCH_TARGET))).clicked();
        let focus = self.files_page.focus.take();
        let mut focus_to = self.focus_to.take();
        let mut older = None;
        ScrollArea::vertical().id_salt("crewcraft-files-page").auto_shrink(false).show(ui, |ui| {
            for (index, row) in (0..self.files_page.count()).filter_map(|index| Some((index, self.file_row(index)?))) {
                let name = format!("{} ({})", row.name, short_size(row.size));
                let from = row.from;
                let (show, show_named) = if self.files_page.libraries {
                    ("Show in library", format!("Show in library {}", row.name))
                } else {
                    ("Show message", format!("Show message with {}", row.name))
                };
                let buttons = |ui: &mut Ui| {
                    let chip = FileChip { file: row.file, size: row.size, name: row.name.clone() };
                    if viewer::button(ui, &mut focus_to, &chip) {
                        *pick = Some(Pick::View(row.file));
                    }
                    for (says, named, what) in [("Save", format!("Save {}", row.name), Pick::Save(index)), (show, show_named, Pick::Show(index))] {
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
            let page = &mut self.files_page;
            if page.libraries {
                page.after = page.documents.last().map(FoundDocument::spot);
            } else {
                page.ask.after = page.files.last().map(|file| file.place.clone());
            }
        }
        self.focus_to = focus_to;
        if older.is_some() || again {
            self.files_page.failed = None;
            self.ask_files();
        }
        if again {
            self.focus_to = Some(crate::Return::Area);
        }
    }
}
