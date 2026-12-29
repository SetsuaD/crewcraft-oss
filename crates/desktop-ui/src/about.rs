//! What this app is: its version, and the licenses of the software in it (T471).
//!
//! Owns: the About dialog, its list of names with a box to find one, the text of the chosen one, and the buttons that open
//! it, before signing in too. Called by `lib.rs`. What the package's files say is read by `licenses`, when the dialog opens.

use egui::{Align2, Button, Id, Key, Label, RichText, ScrollArea, TextEdit, Ui, vec2};

use crate::licenses::{License, ReadFile, licenses};
use crate::{PHONE_MAX_WIDTH, TOUCH_TARGET, Window, app_bar_button, live_label};

#[derive(Default)]
pub(crate) struct About {
    /// The version in words, and the way to the package's files; `None` until the app gives them.
    given: Option<(String, ReadFile)>,
    pub(crate) open: bool,
    /// Read when the dialog opens, and let go when it closes.
    list: Vec<License>,
    find: String,
    /// The one whose text is shown.
    shown: Option<usize>,
    /// The control that opened the dialog.
    opener: Option<Id>,
    focus_to: Option<Focus>,
}

/// What gets the focus next.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Done,
    Back,
    Listed(usize),
}

impl Window {
    /// Let the person see which `version` this is and what `read` finds of its license files.
    pub fn offer_about(&mut self, version: String, read: ReadFile) {
        self.about = About { given: Some((version, read)), ..About::default() };
    }

    pub(crate) fn about_offered(&self) -> bool {
        self.about.given.is_some()
    }

    /// The button that opens the dialog, in the app bar or, `wide`, in a phone's Account pane.
    pub(crate) fn about_button(&mut self, ui: &mut Ui, wide: bool) {
        if !self.about_offered() {
            return;
        }
        let button = if wide {
            ui.add_sized([ui.available_width(), TOUCH_TARGET], Button::new("About CrewCraft"))
        } else {
            app_bar_button(ui, 40.0, self.about.open, "About")
        };
        if button.clicked() {
            self.open_about(Some(button.id));
        }
    }

    /// The same under the forms before the chat.
    pub(crate) fn about_link(&mut self, ui: &mut Ui) {
        if !self.about_offered() {
            return;
        }
        ui.add_space(8.0);
        let height = if ui.ctx().content_rect().width() < PHONE_MAX_WIDTH { TOUCH_TARGET } else { ui.spacing().interact_size.y };
        let button = ui.add(Button::new("About CrewCraft").frame(false).min_size(vec2(0.0, height)));
        if button.clicked() {
            self.open_about(Some(button.id));
        }
    }

    pub(crate) fn open_about(&mut self, opener: Option<Id>) {
        let Some((version, read)) = self.about.given.take() else { return };
        let list = licenses(&*read);
        self.about = About { given: Some((version, read)), open: true, list, opener, focus_to: Some(Focus::Done), ..About::default() };
    }

    /// The dialog, over whatever the window shows. Esc closes it, or the text in it first.
    pub(crate) fn about_ui(&mut self, ui: &mut Ui) {
        let form = &mut self.about;
        let (true, Some((version, _))) = (form.open, &form.given) else { return };
        let (mut close, mut back) = (false, false);
        let screen = ui.ctx().content_rect().size();
        let phone = screen.x < PHONE_MAX_WIDTH;
        let id = Id::unique("crewcraft-about");
        // Hung from the top, so that it stays in its place while the list gets shorter.
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(560.0));
            if phone {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            let height = |above: f32| (screen.y - above).max(80.0);
            if let Some((index, shown)) = form.shown.and_then(|index| Some((index, form.list.get(index)?))) {
                ui.add(Label::new(RichText::new(&shown.name).heading()).wrap());
                ui.add(Label::new(format!("License: {}", shown.license)).wrap());
                let text = ScrollArea::vertical().id_salt(("about-text", index)).max_height(height(230.0)).min_scrolled_height(height(230.0));
                text.auto_shrink([false, true]).show(ui, |ui| ui.add(Label::new(&shown.text).wrap()));
                ui.add_space(8.0);
                let button = ui.button("Back to the list");
                if form.focus_to.take_if(|to| *to == Focus::Back).is_some() {
                    button.request_focus();
                }
                back = button.clicked();
                return;
            }
            ui.heading("About CrewCraft");
            ui.add(Label::new(version).wrap());
            if form.list.is_empty() {
                ui.label("This copy came without its license files. Every package of CrewCraft has them.");
            } else {
                ui.label("CrewCraft is open source and contains the software listed here. Choose a name to read its license.");
                let label = ui.label("Find a name");
                let find = ui.add(TextEdit::singleline(&mut form.find).desired_width(f32::INFINITY));
                let find = find.labelled_by(label.id);
                let wanted = form.find.trim().to_lowercase();
                let listed = || form.list.iter().enumerate().filter(|(_, listed)| listed.name.to_lowercase().contains(&wanted));
                let count = listed().count();
                if !wanted.is_empty() {
                    live_label(ui, "crewcraft-about-found", RichText::new(format!("{count} of {} shown.", form.list.len())));
                }
                let max = height(310.0);
                // A shorter list starts at its top.
                let mut list = ScrollArea::vertical().id_salt("about-list").max_height(max).min_scrolled_height(max).auto_shrink([false, true]);
                if find.changed() {
                    list = list.vertical_scroll_offset(0.0);
                }
                list.show(ui, |ui| {
                    for (index, license) in listed() {
                        let button =
                            ui.push_id(index, |ui| ui.add(Button::new(format!("{}: {}", license.name, license.license)).frame(false).wrap())).inner;
                        if form.focus_to.take_if(|to| *to == Focus::Listed(index)).is_some() {
                            button.request_focus();
                            button.scroll_to_me(None);
                        }
                        if button.gained_focus() {
                            button.scroll_to_me(None);
                        }
                        if button.clicked() {
                            (form.shown, form.focus_to) = (Some(index), Some(Focus::Back));
                        }
                    }
                });
            }
            ui.add_space(8.0);
            let done = ui.button("Done");
            if form.focus_to.take_if(|to| *to == Focus::Done).is_some() {
                done.request_focus();
            }
            close = done.clicked();
        });
        let escape = dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape));
        let form = &mut self.about;
        if back || (escape && form.shown.is_some()) {
            form.focus_to = form.shown.take().map(Focus::Listed);
        } else if close || escape {
            let opener = form.opener.take();
            *form = About { given: form.given.take(), ..About::default() };
            self.give_focus_back(opener);
        }
    }
}
