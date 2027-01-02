//! How the app looks for everybody, set by an administrator of the server (task T654, REQUIREMENTS 2.19): the organization's
//! name and logo (task T655), the theme and the colors to begin with, and themes of its own with who may use them.
//!
//! Owns: the dialog, and the theme that the window shows while somebody tries it, which is nobody else's. Called by: `lib.rs`,
//! `go_to`, `attach` (the theme file that was chosen) and `administration` (the server's answers). Calls: `colors`, which draws
//! the window with the tried theme. The app reads the file and says whether it is a theme; what the server takes is its own to
//! say. A phone adds no theme and no logo: its pickers are for what goes in a message.

use crewcraft_client_core::administration::AdminAct;
use crewcraft_client_core::server_look::{Colors, ListedTheme, LookAct, LookNow, LookSettings};
use crewcraft_theme::{DEFAULT_THEME_ID, Theme, builtin_themes, load_addon};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
use egui::{Align2, Button, Id, Key, Label, RichText, Ui, Visuals, vec2};

use crate::appearance::Mode;
use crate::attach::{FilesFor, FilesFrom};
use crate::logo::Logo;
use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, author_text, focus_if, form_field, live_label, one_line, scrolled};

/// How high a logo is drawn here, in points.
const LOGO: f32 = 32.0;
/// The longest name of the organization, in characters.
const MAX_NAME: usize = 64;

#[derive(Default)]
pub(crate) struct ServerLook {
    /// The server says how apps look.
    pub(crate) offered: bool,
    pub(crate) open: bool,
    opener: Option<Id>,
    /// What the server was asked and has not answered yet.
    asked: Option<AdminAct>,
    /// How it is on the server; `None` before the first answer.
    now: Option<LookNow>,
    /// The logo there, when it can be drawn.
    logo: Option<Logo>,
    /// The id and the name of the themes that every app has; the one without an id is the app's own.
    builtin: Vec<(Option<String>, String)>,
    /// The settings as they are in the form.
    name: String,
    theme: Option<String>,
    colors: Colors,
    page: Page,
    /// What the last change did, or why something was not done.
    says: String,
    focus_to: Option<Focus>,
}

/// What the dialog shows.
#[derive(Default)]
enum Page {
    #[default]
    Settings,
    /// The path of a theme file or of a picture is typed, where the system has no file chooser.
    Path {
        path: String,
        logo: bool,
    },
    /// A theme that is not on the server yet, or another version of one. This window is drawn with it.
    Trying {
        file: Vec<u8>,
        theme: Box<Theme>,
        mode: Mode,
        whom: Whom,
    },
    For {
        theme: ListedTheme,
        whom: Whom,
    },
    Removing(ListedTheme),
    /// A logo that is not on the server yet.
    Logo {
        file: Vec<u8>,
        logo: Logo,
    },
    RemovingLogo,
}

/// Who may use a theme, as it is being chosen.
#[derive(Default)]
struct Whom {
    some: bool,
    chosen: Vec<String>,
}

impl Whom {
    fn of(groups: &[String]) -> Self {
        Self { some: !groups.is_empty(), chosen: groups.to_vec() }
    }

    /// The groups, none for everybody; `None` while only some may use it and no group is chosen.
    fn groups(&self) -> Option<Vec<String>> {
        match self.some {
            false => Some(Vec::new()),
            true => Some(self.chosen.clone()).filter(|chosen| !chosen.is_empty()),
        }
    }

    fn ui(&mut self, ui: &mut Ui, known: &[String]) {
        ui.radio_value(&mut self.some, false, "Everybody may use it");
        let gone: Vec<String> = self.chosen.iter().filter(|group| !known.contains(group)).cloned().collect();
        if known.is_empty() && gone.is_empty() {
            ui.add(
                Label::new(
                    "There are no groups of people here yet. An administrator makes them under Groups of people, or the operator on the server.",
                )
                .wrap(),
            );
            return;
        }
        ui.radio_value(&mut self.some, true, "Only the people of these groups");
        if !self.some {
            return;
        }
        ui.indent("crewcraft-look-groups", |ui| {
            for group in known.iter().chain(&gone) {
                let mut is = self.chosen.contains(group);
                let label = if known.contains(group) { group.clone() } else { format!("{group} (nobody is in it)") };
                if ui.checkbox(&mut is, label).changed() {
                    self.chosen.retain(|other| other != group);
                    self.chosen.extend(is.then(|| group.clone()));
                }
            }
        });
    }
}

/// A control of the dialog that keyboard focus moves to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Focus {
    Name,
    Save,
    Add,
    Logo,
    /// "Who may use it" of the theme with this id.
    Who(String),
    /// The first control of a page.
    First,
    Done,
}

/// What the administrator pressed.
enum Did {
    Save,
    Add,
    AddLogo,
    AskRemoveLogo,
    Read(String),
    Give,
    Who(ListedTheme),
    SaveWho,
    AskRemove(ListedTheme),
    Remove,
    Back,
    Close,
}

pub fn colors_word(colors: Colors) -> &'static str {
    match colors {
        Colors::AsDevice => "as the device is set",
        Colors::Light => "light",
        Colors::Dark => "dark",
    }
}

/// A theme of the server in one line: what it is called, and who may use it.
pub fn theme_line(theme: &ListedTheme) -> String {
    format!("{} {}, for {}", author_text(&theme.name), theme.version, for_whom(&theme.groups))
}

fn for_whom(groups: &[String]) -> String {
    if groups.is_empty() { "everybody".to_owned() } else { groups.join(", ") }
}

impl ServerLook {
    fn ask(&mut self, act: LookAct) -> Action {
        let act = AdminAct::Look(act);
        self.asked = Some(act.clone());
        Action::Room(Command::Administer(act))
    }

    /// The form shows what `settings` say.
    fn fill(&mut self, settings: &LookSettings) {
        self.name = settings.organization.clone().unwrap_or_default();
        self.theme = settings.theme.clone().filter(|id| id != DEFAULT_THEME_ID);
        self.colors = settings.colors;
    }

    /// The theme this window is to show, and in which colors, while somebody tries it.
    pub(crate) fn tried(&self) -> Option<(&Theme, Mode)> {
        match &self.page {
            Page::Trying { theme, mode, .. } => Some((theme, *mode)),
            _ => None,
        }
    }

    fn back(&mut self) {
        let focus = match std::mem::take(&mut self.page) {
            Page::For { theme, .. } | Page::Removing(theme) => Focus::Who(theme.id),
            Page::Logo { .. } | Page::RemovingLogo | Page::Path { logo: true, .. } => Focus::Logo,
            _ => Focus::Add,
        };
        self.focus_to = Some(focus);
    }

    /// The server did `act`, and it is as `now` says.
    fn is_changed(&mut self, act: &LookAct, now: LookNow) {
        let called = |id: &str| now.themes.iter().find(|theme| theme.id == id).map(theme_line).unwrap_or_default();
        match act {
            LookAct::Read => {
                self.fill(&now.settings);
                self.focus_to = Some(Focus::Name);
            }
            LookAct::Set(_) => {
                self.fill(&now.settings);
                self.says = "Saved. The apps of everybody follow within ten minutes.".to_owned();
                self.focus_to = Some(Focus::Save);
            }
            LookAct::Add { .. } => {
                let id = if let Page::Trying { theme, .. } = &self.page { theme.id.clone() } else { String::new() };
                self.says = format!("The server has {}.", called(&id));
                self.page = Page::Settings;
                self.focus_to = Some(Focus::Who(id));
            }
            LookAct::For { theme, .. } => {
                self.says = format!("Saved: {}.", called(theme));
                self.back();
            }
            LookAct::Remove { theme } => {
                self.says = "Removed. Whoever used it gets the theme to begin with.".to_owned();
                self.theme.take_if(|id| id == theme);
                self.page = Page::Settings;
                self.focus_to = Some(Focus::Add);
            }
            LookAct::Logo(logo) => {
                let done = if logo.is_some() { "The server has the logo." } else { "The logo is removed." };
                self.says = format!("{done} The apps of everybody follow within ten minutes.");
                self.back();
            }
        }
        self.logo = now.logo.as_deref().and_then(Logo::read);
        self.now = Some(now);
    }
}

impl Window {
    /// Whether this person can set how the app looks for everybody.
    pub(crate) fn sets_look(&self) -> bool {
        self.administration.offered && self.server_look.offered
    }

    /// The button in a phone's Account pane.
    pub(crate) fn server_look_button(&mut self, ui: &mut Ui) {
        if self.sets_look() {
            let button = ui.add_sized([ui.available_width(), TOUCH_TARGET], Button::new("Look of the app for everybody"));
            if button.clicked() {
                self.open_server_look(Some(button.id));
            }
        }
    }

    pub(crate) fn open_server_look(&mut self, opener: Option<Id>) {
        let builtin = builtin_themes().into_iter().map(|theme| (Some(theme.id).filter(|id| id != DEFAULT_THEME_ID), theme.name));
        let mut form = ServerLook { offered: true, open: true, opener, builtin: builtin.collect(), ..ServerLook::default() };
        form.focus_to = Some(Focus::Done);
        self.actions.push(form.ask(LookAct::Read));
        self.server_look = form;
    }

    /// The server's answer about the look. One that nobody waits for any more is not shown.
    pub(crate) fn look_administered(&mut self, act: &AdminAct, answer: Result<Administered, String>) {
        let form = &mut self.server_look;
        if !form.open || form.asked.as_ref() != Some(act) {
            return;
        }
        form.asked = None;
        match (act, answer) {
            (AdminAct::Look(act), Ok(Administered::Look(now))) => form.is_changed(act, now),
            (_, Ok(_)) => form.says = "The server's answer was not understood.".to_owned(),
            (_, Err(why)) => {
                form.says = why;
                form.focus_to = Some(match form.page {
                    Page::Settings if form.now.is_none() => Focus::Done,
                    Page::Settings => Focus::Save,
                    _ => Focus::First,
                });
            }
        }
    }

    /// A theme file was read, or is none that can be used.
    pub(crate) fn theme_read(&mut self, read: Result<Vec<u8>, String>) {
        let form = &mut self.server_look;
        if !form.open || !matches!(form.page, Page::Settings | Page::Path { logo: false, .. }) {
            return;
        }
        let read = read.and_then(|file| match load_addon(&file) {
            Ok(addon) => Ok((file, addon.theme)),
            Err(error) => Err(format!("This theme cannot be used: {error}.")),
        });
        match read {
            Ok((file, theme)) => {
                let there = form.now.iter().flat_map(|now| &now.themes).find(|there| there.id == theme.id);
                let whom = there.map(|there| Whom::of(&there.groups)).unwrap_or_default();
                form.says.clear();
                form.page = Page::Trying { file, theme: Box::new(theme), mode: Mode::System, whom };
                form.focus_to = Some(Focus::First);
            }
            Err(why) => {
                form.says = why;
                form.focus_to = Some(if matches!(form.page, Page::Path { .. }) { Focus::First } else { Focus::Add });
            }
        }
    }

    /// A logo was made of a picture, or none can be.
    pub(crate) fn logo_read(&mut self, read: Result<Vec<u8>, String>) {
        let form = &mut self.server_look;
        if !form.open || !matches!(form.page, Page::Settings | Page::Path { logo: true, .. }) {
            return;
        }
        let read = read.and_then(|file| Logo::read(&file).map(|logo| (file, logo)).ok_or_else(|| "This picture cannot be used.".to_owned()));
        match read {
            Ok((file, logo)) => {
                form.says.clear();
                form.page = Page::Logo { file, logo };
                form.focus_to = Some(Focus::First);
            }
            Err(why) => {
                form.says = why;
                form.focus_to = Some(if matches!(form.page, Page::Path { .. }) { Focus::First } else { Focus::Logo });
            }
        }
    }

    /// Ask for the path of a theme file, or of a picture for the logo, as there is no file chooser.
    pub(crate) fn type_look_path(&mut self, logo: bool) {
        if self.server_look.open {
            self.server_look.page = Page::Path { path: String::new(), logo };
            self.server_look.focus_to = Some(Focus::First);
        }
    }

    /// The dialog, over whatever the window shows. Esc goes back to the settings, then closes it.
    pub(crate) fn server_look_ui(&mut self, ui: &mut Ui) {
        if !self.server_look.open {
            return;
        }
        let from = self.files_from();
        let form = &mut self.server_look;
        let mut did = None;
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-server-look");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(560.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            did = scrolled(ui, |ui| if matches!(form.page, Page::Settings) { settings_ui(ui, form, from) } else { page_ui(ui, form) });
        });
        if dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            did = Some(if matches!(form.page, Page::Settings) { Did::Close } else { Did::Back });
        }
        if let Some(did) = did {
            self.server_look_did(did);
        }
    }

    fn server_look_did(&mut self, did: Did) {
        let form = &mut self.server_look;
        form.says.clear();
        let act = match did {
            Did::Close => {
                let opener = form.opener.take();
                self.server_look = ServerLook { offered: form.offered, ..ServerLook::default() };
                return self.give_focus_back(opener);
            }
            Did::Back => {
                // What is still on its way belongs to the page that is closed.
                form.asked = None;
                return form.back();
            }
            Did::Save => {
                let organization = Some(form.name.trim().to_owned()).filter(|name| !name.is_empty());
                LookAct::Set(LookSettings { colors: form.colors, organization, theme: form.theme.clone() })
            }
            Did::Add if self.chooses_files => {
                // The button has the keyboard again when the chooser closes.
                form.focus_to = Some(Focus::Add);
                return self.actions.push(Action::ChooseFiles(FilesFor::Theme));
            }
            Did::Add => return self.type_look_path(false),
            Did::AddLogo if self.chooses_files => {
                form.focus_to = Some(Focus::Logo);
                return self.actions.push(Action::ChooseFiles(FilesFor::Logo));
            }
            Did::AddLogo => return self.type_look_path(true),
            Did::AskRemoveLogo => {
                form.page = Page::RemovingLogo;
                form.focus_to = Some(Focus::First);
                return;
            }
            Did::Read(path) => {
                let path = path.into();
                let read = if matches!(form.page, Page::Path { logo: true, .. }) { Command::ReadLogo { path } } else { Command::ReadTheme { path } };
                return self.actions.push(Action::Room(read));
            }
            Did::Who(theme) => {
                form.page = Page::For { whom: Whom::of(&theme.groups), theme };
                form.focus_to = Some(Focus::First);
                return;
            }
            Did::AskRemove(theme) => {
                form.page = Page::Removing(theme);
                form.focus_to = Some(Focus::First);
                return;
            }
            Did::Give | Did::SaveWho | Did::Remove => {
                let act = match &form.page {
                    Page::Trying { file, whom, .. } => whom.groups().map(|groups| LookAct::Add { file: file.clone(), groups }),
                    Page::For { theme, whom } => whom.groups().map(|groups| LookAct::For { theme: theme.id.clone(), groups }),
                    Page::Removing(theme) => Some(LookAct::Remove { theme: theme.id.clone() }),
                    Page::Logo { file, .. } => Some(LookAct::Logo(Some(file.clone()))),
                    Page::RemovingLogo => Some(LookAct::Logo(None)),
                    Page::Settings | Page::Path { .. } => return,
                };
                match act {
                    Some(act) => act,
                    None => {
                        form.says = "Choose at least one group, or let everybody use it.".to_owned();
                        return;
                    }
                }
            }
        };
        let action = form.ask(act);
        self.actions.push(action);
    }
}

/// A button that also says, for a screen reader, what it is about.
fn button(ui: &mut Ui, text: &str, about: Option<&str>, enabled: bool, focus: Option<(&mut Option<Focus>, Focus)>) -> bool {
    let button = ui.add_enabled(enabled, Button::new(text).wrap());
    if let Some(about) = about {
        ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("{text}: {about}")));
    }
    if let Some((focus_to, focus)) = focus.filter(|_| enabled) {
        focus_if(focus_to, focus, &button);
    }
    if button.gained_focus() {
        button.scroll_to_me(None);
    }
    button.clicked()
}

/// The logo on a light and on a dark ground, as people may choose either.
fn on_both(ui: &mut Ui, logo: &mut Logo) {
    ui.horizontal_wrapped(|ui| {
        let wide = ui.available_width() / 2.0 - 32.0;
        for ground in [Visuals::light().panel_fill, Visuals::dark().panel_fill] {
            egui::Frame::new().fill(ground).inner_margin(8.0).corner_radius(4.0).show(ui, |ui| logo.draw(ui, LOGO, wide));
        }
    });
}

fn says(ui: &mut Ui, form: &ServerLook) {
    let waits = if form.asked.is_some() { "Asking the server…" } else { "" };
    let says = if form.says.is_empty() { waits } else { &form.says };
    live_label(ui, "crewcraft-server-look-says", RichText::new(says));
}

fn settings_ui(ui: &mut Ui, form: &mut ServerLook, from: FilesFrom) -> Option<Did> {
    let mut did = None;
    let waits = form.asked.is_some();
    ui.heading("Look of the app for everybody");
    let text = "You are an administrator. This is how the app looks for everybody who signs in here, until they choose another theme or other colors for their device. What you change is written to the server's audit log with your name.";
    ui.add(Label::new(text).wrap());
    ui.add_space(8.0);
    if form.now.is_none() {
        says(ui, form);
    }
    if let Some(now) = &form.now {
        let label = ui.add(Label::new("Name of the organization, in the title bar (optional)").wrap());
        let name = form_field(ui, one_line(&mut form.name).char_limit(MAX_NAME)).labelled_by(label.id);
        focus_if(&mut form.focus_to, Focus::Name, &name);
        ui.add_space(8.0);
        ui.strong("Theme to begin with");
        for (id, name) in &form.builtin {
            ui.radio_value(&mut form.theme, id.clone(), name);
        }
        for theme in &now.themes {
            ui.radio_value(&mut form.theme, Some(theme.id.clone()), author_text(&theme.name));
        }
        if now.themes.iter().any(|theme| Some(&theme.id) == form.theme.as_ref() && !theme.groups.is_empty()) {
            ui.add(Label::new("Only some groups may use this theme. The others begin with CrewCraft's own.").wrap());
        }
        ui.add_space(8.0);
        ui.strong("Colors to begin with");
        for (colors, label) in [(Colors::AsDevice, "As each device is set"), (Colors::Light, "Light"), (Colors::Dark, "Dark")] {
            ui.radio_value(&mut form.colors, colors, label);
        }
        ui.add_space(4.0);
        if button(ui, "Save", None, !waits, Some((&mut form.focus_to, Focus::Save))) {
            did = Some(Did::Save);
        }
        // Beside what was pressed, also where the page is longer than the screen.
        says(ui, form);
        ui.add_space(4.0);
        ui.strong("Logo, beside the name");
        match &mut form.logo {
            Some(logo) => on_both(ui, logo),
            None if now.logo.is_some() => _ = ui.add(Label::new("There is one, and this app cannot draw it.").wrap()),
            None => _ = ui.label("None yet."),
        }
        ui.horizontal_wrapped(|ui| {
            if from != FilesFrom::Phone {
                let choose = if now.logo.is_some() { "Choose another logo" } else { "Choose a logo" };
                if button(ui, choose, None, !waits, Some((&mut form.focus_to, Focus::Logo))) {
                    did = Some(Did::AddLogo);
                }
            }
            if now.logo.is_some() && button(ui, "Remove the logo", None, !waits, None) {
                did = Some(Did::AskRemoveLogo);
            }
        });
        ui.add_space(8.0);
        ui.strong("Themes of the organization");
        if now.themes.is_empty() {
            ui.label("None yet.");
        }
        for theme in &now.themes {
            ui.add_space(4.0);
            ui.push_id(&theme.id, |ui| {
                ui.add(Label::new(theme_line(theme)).wrap());
                ui.horizontal_wrapped(|ui| {
                    let name = author_text(&theme.name);
                    if button(ui, "Who may use it", Some(&name), !waits, Some((&mut form.focus_to, Focus::Who(theme.id.clone())))) {
                        did = Some(Did::Who(theme.clone()));
                    }
                    if button(ui, "Remove", Some(&name), !waits, None) {
                        did = Some(Did::AskRemove(theme.clone()));
                    }
                });
            });
        }
        ui.add_space(8.0);
        if from == FilesFrom::Phone {
            ui.add(Label::new("A logo and themes are added on a computer.").wrap());
        } else if button(ui, "Add a theme", None, !waits, Some((&mut form.focus_to, Focus::Add))) {
            did = Some(Did::Add);
        }
        ui.add_space(8.0);
    }
    if button(ui, "Done", None, true, Some((&mut form.focus_to, Focus::Done))) {
        did = Some(Did::Close);
    }
    did
}

/// The page over the settings that is open.
fn page_ui(ui: &mut Ui, form: &mut ServerLook) -> Option<Did> {
    let waits = form.asked.is_some();
    let heading = |ui: &mut Ui, text: String| ui.add(Label::new(RichText::new(text).heading()).wrap());
    let known = form.now.as_ref().map(|now| now.groups.clone()).unwrap_or_default();
    let mut enter = false;
    let (yes, no, about): (&'static str, &'static str, Option<String>) = match &mut form.page {
        Page::Settings => return None,
        Page::Path { path, logo } => {
            let (title, what) = if *logo { ("Choose a logo", "Path of the picture") } else { ("Add a theme", "Path of the theme file") };
            heading(ui, title.to_owned());
            let label = ui.label(what);
            let field = form_field(ui, one_line(path)).labelled_by(label.id);
            focus_if(&mut form.focus_to, Focus::First, &field);
            enter = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            ("Try it", "Cancel", None)
        }
        Page::Logo { logo, .. } => {
            heading(ui, "Use this logo?".to_owned());
            ui.add(Label::new("Nobody else sees it yet. This is how it looks on light and on dark colors.").wrap());
            on_both(ui, logo);
            ("Use it", "Cancel", None)
        }
        Page::RemovingLogo => {
            heading(ui, "Remove the logo?".to_owned());
            ui.add(Label::new("Only the name is shown then. The file goes from the server; you can add it again.").wrap());
            ("Remove", "Keep it", Some("the logo".to_owned()))
        }
        Page::Trying { theme, mode, whom, .. } => {
            let there = form.now.iter().flat_map(|now| &now.themes).find(|there| there.id == theme.id);
            heading(ui, format!("{} {}", author_text(&theme.name), theme.version));
            ui.add(Label::new("This window shows it now. Nobody else sees it yet.").wrap());
            ui.add(Label::new(format!("By {}, license {}.", author_text(&theme.author), author_text(&theme.license))).wrap());
            if let Some(there) = there {
                ui.add(Label::new(format!("It takes the place of version {} on the server.", there.version)).wrap());
            }
            ui.add_space(8.0);
            ui.strong("Show it");
            for (look, label) in [(Mode::System, "As this device is set"), (Mode::Light, "Light"), (Mode::Dark, "Dark")] {
                let radio = ui.radio_value(mode, look, label);
                if look == Mode::System {
                    focus_if(&mut form.focus_to, Focus::First, &radio);
                }
            }
            if !theme.has_dark() {
                ui.label("It has no dark colors, so it is light everywhere.");
            }
            ui.add_space(8.0);
            ui.strong("Who may use it");
            whom.ui(ui, &known);
            (if there.is_some() { "Replace it on the server" } else { "Add it to the server" }, "Cancel", None)
        }
        Page::For { theme, whom } => {
            heading(ui, format!("Who may use {}", author_text(&theme.name)));
            whom.ui(ui, &known);
            ("Save", "Back", None)
        }
        Page::Removing(theme) => {
            heading(ui, format!("Remove {}?", author_text(&theme.name)));
            ui.add(Label::new("Whoever uses it gets the theme to begin with. The file goes from the server; you can add it again.").wrap());
            ("Remove", "Keep it", Some(author_text(&theme.name).into_owned()))
        }
    };
    says(ui, form);
    ui.add_space(4.0);
    let mut did = None;
    ui.horizontal_wrapped(|ui| {
        // What needs no second thought has the keyboard first; a page without a field or a choice begins here.
        let first = |focus_to| Some((focus_to, Focus::First));
        let pressed = button(ui, yes, about.as_deref(), !waits, None);
        if button(ui, no, None, true, first(&mut form.focus_to)) {
            did = Some(Did::Back);
        }
        if pressed || enter && !waits {
            did = match &form.page {
                Page::Settings => None,
                Page::Path { path, .. } if path.trim().is_empty() => None,
                Page::Path { path, .. } => Some(Did::Read(path.trim().to_owned())),
                Page::Trying { .. } | Page::Logo { .. } => Some(Did::Give),
                Page::For { .. } => Some(Did::SaveWho),
                Page::Removing(_) | Page::RemovingLogo => Some(Did::Remove),
            };
        }
    });
    did
}
