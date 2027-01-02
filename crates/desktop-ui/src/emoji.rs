//! The emoji to choose from (task T642), and how reactions show (task T643).
//!
//! Owns: the Emoji button by the message box and its dialog: groups, finding one by its name, skin tones, and those used
//! lately. Called by the composer and `go_to`, where what is chosen goes into the message box through `format_bar`, and by
//! a message's More reactions, where it is a reaction to that message.
//!
//! They are drawn with the device's own emoji font, which the app finds and `add_emoji_fonts` takes: Inter has none. A device
//! without one shows boxes, which the dialog says; the names, and what is sent, are right all the same. Inter does have a few
//! signs that are also emoji, such as the heart, so `runs` tells which parts of a text are drawn with `family()`.

use crewcraft_ui_model::{Command, MessageReactions, Reaction};
use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily, LayoutJob, TextFormat};
use egui::{
    Align2, Button, Color32, Context, FontData, FontFamily, FontId, Id, Key, Label, Response, Role, ScrollArea, Sense, TextStyle, Ui, WidgetInfo,
    vec2,
};
use emojis::{Emoji, Group, SkinTone};
use unicode_segmentation::UnicodeSegmentation;

use crate::{Action, PHONE_MAX_WIDTH, Return, Window, focus_if, list_height, one_line, scrolled, small, touch_sized};

const CELL: f32 = 44.0;
const LARGE: f32 = 26.0;
/// How many used lately are kept.
const LATELY: usize = 24;

const GROUPS: [(Group, &str); 9] = [
    (Group::SmileysAndEmotion, "Smileys"),
    (Group::PeopleAndBody, "People"),
    (Group::AnimalsAndNature, "Nature"),
    (Group::FoodAndDrink, "Food"),
    (Group::TravelAndPlaces, "Travel"),
    (Group::Activities, "Activities"),
    (Group::Objects, "Objects"),
    (Group::Symbols, "Symbols"),
    (Group::Flags, "Flags"),
];

const TONES: [(SkinTone, &str); 6] = [
    (SkinTone::Default, "No skin tone"),
    (SkinTone::Light, "Light skin tone"),
    (SkinTone::MediumLight, "Medium light skin tone"),
    (SkinTone::Medium, "Medium skin tone"),
    (SkinTone::MediumDark, "Medium dark skin tone"),
    (SkinTone::Dark, "Dark skin tone"),
];

/// The fonts for text that is emoji: the device's emoji font first, then Inter.
pub(crate) fn family() -> FontFamily {
    FontFamily::Name("emoji".into())
}

/// Draw emoji with `fonts`, the device's, the best first: before Inter where a text is known to be emoji, and after it elsewhere.
pub fn add_emoji_fonts(ctx: &Context, fonts: Vec<FontData>) {
    let place = |family, priority| InsertFontFamily { family, priority };
    let families = vec![
        place(family(), FontPriority::Highest),
        place(FontFamily::Proportional, FontPriority::Lowest),
        place(FontFamily::Monospace, FontPriority::Lowest),
    ];
    // Each one goes before those that are there.
    for (place, font) in fonts.into_iter().enumerate().rev() {
        ctx.add_font(FontInsert { name: format!("device emoji {place}"), data: font, families: families.clone() });
    }
}

/// `text` in parts that are emoji (`true`) and parts that are not.
pub(crate) fn runs(text: &str) -> Vec<(bool, &str)> {
    if text.is_ascii() {
        return vec![(false, text)];
    }
    let mut runs: Vec<(bool, std::ops::Range<usize>)> = Vec::new();
    for (at, character) in text.grapheme_indices(true) {
        let (is, end) = (egui::has_emoji_presentation(character), at + character.len());
        match runs.last_mut() {
            Some((was, run)) if *was == is => run.end = end,
            _ => runs.push((is, at..end)),
        }
    }
    runs.into_iter().map(|(is, run)| (is, &text[run])).collect()
}

/// Whether there is an emoji in `text`.
pub(crate) fn any(text: &str) -> bool {
    !text.is_ascii() && text.graphemes(true).any(egui::has_emoji_presentation)
}

struct Picker {
    /// The room and the message it is a reaction to; `None` for the message box.
    reaction_to: Option<(String, u64)>,
    find: String,
    /// `None` shows those used lately.
    group: Option<Group>,
    focus_find: bool,
}

pub(crate) struct Emojis {
    /// The server takes any emoji as a reaction.
    pub(crate) any_reaction: bool,
    /// The button was pressed.
    asked: bool,
    picker: Option<Picker>,
    /// The newest first.
    lately: Vec<&'static Emoji>,
    tone: SkinTone,
}

impl Default for Emojis {
    fn default() -> Self {
        Self { any_reaction: false, asked: false, picker: None, lately: Vec::new(), tone: SkinTone::Default }
    }
}

/// Those whose name, or whose short name in other programs, has every word of `words`.
fn found(words: &str) -> impl Iterator<Item = &'static Emoji> {
    let words: Vec<String> = words.split([' ', ':', '_']).filter(|word| !word.is_empty()).map(str::to_lowercase).collect();
    let has = |emoji: &Emoji, word: &String| {
        emoji.name().to_lowercase().contains(word.as_str()) || emoji.shortcodes().any(|short| short.contains(word.as_str()))
    };
    emojis::iter().filter(move |emoji| words.iter().all(|word| has(emoji, word)))
}

impl Emojis {
    pub(crate) fn dialog_open(&self) -> bool {
        self.picker.is_some()
    }

    pub(crate) fn button_ui(&mut self, ui: &mut Ui, focus_to: &mut Option<Return>) {
        let button = ui.button("Emoji");
        focus_if(focus_to, Return::Emoji, &button);
        self.asked |= button.clicked();
        if button.gained_focus() {
            button.scroll_to_me(None);
        }
    }

    pub(crate) fn open(&mut self) {
        self.open_with(None);
    }

    /// For a reaction to the message at this cursor of this room.
    pub(crate) fn open_for(&mut self, message: (String, u64)) {
        self.open_with(Some(message));
    }

    pub(crate) fn room_gone(&mut self, room: &str) {
        self.picker.take_if(|picker| picker.reaction_to.as_ref().is_some_and(|(of, _)| of == room));
    }

    fn open_with(&mut self, reaction_to: Option<(String, u64)>) {
        let group = if self.lately.is_empty() { Some(Group::SmileysAndEmotion) } else { None };
        self.picker = Some(Picker { reaction_to, find: String::new(), group, focus_find: true });
    }

    fn used(&mut self, emoji: &'static Emoji) {
        self.lately.retain(|used| *used != emoji);
        self.lately.insert(0, emoji);
        self.lately.truncate(LATELY);
    }

    fn toned(&self, emoji: &'static Emoji) -> &'static Emoji {
        emoji.with_skin_tone(self.tone).unwrap_or(emoji)
    }

    /// The row of groups; while something is looked for, all of them are searched.
    fn groups_ui(&self, ui: &mut Ui, picker: &mut Picker) {
        ui.horizontal_wrapped(|ui| {
            let groups = GROUPS.iter().map(|(group, label)| (Some(*group), *label));
            for (group, label) in (!self.lately.is_empty()).then_some((None, "Used lately")).into_iter().chain(groups) {
                let shown = picker.find.trim().is_empty() && picker.group == group;
                if ui.add(Button::selectable(shown, label).frame_when_inactive(true)).clicked() {
                    picker.group = group;
                    picker.find.clear();
                }
            }
        });
    }

    /// The skin tones, each on a hand.
    fn tones_ui(&mut self, ui: &mut Ui) {
        let narrow = ui.available_width() < PHONE_MAX_WIDTH / 2.0 + 60.0;
        if narrow {
            ui.label("Skin tone");
        }
        ui.horizontal_wrapped(|ui| {
            if !narrow {
                ui.label("Skin tone");
            }
            ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
            for (tone, label) in TONES {
                let Some(hand) = emojis::get("\u{270B}").and_then(|hand| hand.with_skin_tone(tone)) else { continue };
                if cell(ui, hand, label, self.tone == tone).on_hover_text(label).clicked() {
                    self.tone = tone;
                }
            }
        });
    }

    /// The emoji themselves: the one that was pressed, and the one the pointer or the keyboard is on.
    fn grid_ui(&self, ui: &mut Ui, shown: &[&'static Emoji]) -> (Option<&'static Emoji>, Option<&'static Emoji>) {
        let (mut chosen, mut on) = (None, None);
        ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
        ui.horizontal_wrapped(|ui| {
            for emoji in shown.iter().map(|emoji| self.toned(emoji)) {
                let button = cell(ui, emoji, emoji.name(), false);
                if button.clicked() {
                    chosen = Some(emoji);
                }
                if button.hovered() || button.has_focus() {
                    on = Some(emoji);
                }
            }
        });
        (chosen, on)
    }
}

/// A button that shows `emoji`, called `name`.
fn cell(ui: &mut Ui, emoji: &Emoji, name: &str, selected: bool) -> Response {
    let (rect, _) = ui.allocate_exact_size(vec2(CELL, CELL), Sense::hover());
    let button = ui.interact(rect, Id::unique(("emoji", name)), Sense::click());
    button.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, name));
    if button.gained_focus() {
        button.scroll_to_me(None);
    }
    if ui.is_rect_visible(rect) {
        let look = ui.style().interact_selectable(&button, selected);
        if selected || button.hovered() || button.has_focus() {
            ui.painter().rect(rect, look.corner_radius, look.weak_bg_fill, look.bg_stroke, egui::StrokeKind::Inside);
        }
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, emoji.as_str(), FontId::new(LARGE, family()), look.text_color());
    }
    button
}

/// What a reaction is called: one of the six by its name, any other as its emoji is.
pub(crate) fn name_of(reaction: &Reaction) -> &str {
    reaction.name().unwrap_or_else(|| emojis::get(reaction.emoji()).map_or(reaction.emoji(), Emoji::name))
}

/// A reaction in a line of text: its name, and its emoji where the device can draw it.
pub(crate) fn shown(ui: &Ui, reaction: &Reaction) -> String {
    let (name, emoji) = (name_of(reaction), reaction.emoji());
    if has(ui, emoji) { format!("{name} {emoji}") } else { name.to_owned() }
}

/// `text` in the size of a button's, its emoji in the device's emoji font.
pub(crate) fn laid_out(ui: &Ui, text: &str, color: Color32) -> LayoutJob {
    let plain = TextFormat::simple(TextStyle::Button.resolve(ui.style()), color);
    let row = ui.fonts_mut(|fonts| fonts.row_height(&plain.font_id));
    let mut job = LayoutJob::default();
    for (is_emoji, part) in runs(text) {
        let mut format = plain.clone();
        if is_emoji {
            format.font_id.family = family();
            format.line_height = Some(row);
        }
        job.append(part, 0.0, format);
    }
    job
}

/// A button for a reaction, with how many people it has: the emoji, or its name where the device cannot draw it. It is
/// called by its name either way.
pub(crate) fn reaction_ui(ui: &mut Ui, reaction: Reaction, people: Option<usize>, yours: bool) -> Response {
    let with_count = |what: &str| people.map_or_else(|| what.to_owned(), |people| format!("{what} {people}"));
    let name = with_count(name_of(&reaction));
    let shown = if has(ui, reaction.emoji()) { with_count(reaction.emoji()) } else { name.clone() };
    let text = laid_out(ui, &shown, Color32::PLACEHOLDER);
    let button = ui.add(small(ui, text).selected(yours).frame_when_inactive(yours || people.is_none()));
    ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(name));
    button
}

/// Whether `me` is among those of `reaction`.
pub(crate) fn reacts(reactions: Option<&MessageReactions>, reaction: Reaction, me: &str) -> bool {
    let people = reactions.and_then(|all| all.iter().find(|(kind, _)| *kind == reaction));
    people.is_some_and(|(_, people)| people.iter().any(|person| person == me))
}

/// Whether the device's fonts have `emoji`: an older device lacks the newer ones. What only joins or changes the others is
/// not looked for.
fn has(ui: &Ui, emoji: &str) -> bool {
    let joins = |c: &char| matches!(c, '\u{200D}' | '\u{FE0F}' | '\u{E0020}'..='\u{E007F}');
    ui.fonts_mut(|fonts| emoji.chars().filter(|c| !joins(c)).all(|c| fonts.has_glyph(&FontId::new(LARGE, family()), c)))
}

impl Window {
    /// Show the emoji, for the message box.
    pub(crate) fn open_emoji(&mut self) {
        if self.rooms.selected().is_some_and(|room| self.takes_posts(room)) {
            self.emojis.open();
        }
    }

    /// The dialog, over whatever the window shows. Esc closes it.
    pub(crate) fn emoji_ui(&mut self, ui: &mut Ui) {
        if std::mem::take(&mut self.emojis.asked) {
            self.open_emoji();
        }
        let Some(mut picker) = self.emojis.picker.take() else { return };
        let (mut chosen, mut close) = (None, false);
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-emoji");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(560.0));
            touch_sized(ui);
            scrolled(ui, |ui| {
                ui.heading(if picker.reaction_to.is_some() { "Choose a reaction" } else { "Emoji" });
                ui.horizontal_wrapped(|ui| {
                    let label = ui.label("Find");
                    let width = if screen.x < PHONE_MAX_WIDTH { ui.available_width() } else { 260.0 };
                    let field = ui.add(one_line(&mut picker.find).desired_width(width)).labelled_by(label.id);
                    if std::mem::take(&mut picker.focus_find) {
                        field.request_focus();
                    }
                });
                self.emojis.groups_ui(ui, &mut picker);
                let looked_for = picker.find.trim();
                let mut shown: Vec<&'static Emoji> = match picker.group {
                    _ if !looked_for.is_empty() => found(looked_for).collect(),
                    Some(group) => group.emojis().collect(),
                    None => self.emojis.lately.clone(),
                };
                let has_font = has(ui, "\u{1F600}");
                shown.retain(|emoji| !has_font || has(ui, emoji.as_str()));
                let toned = shown.iter().any(|emoji| emoji.skin_tones().is_some());
                if toned {
                    self.emojis.tones_ui(ui);
                }
                if shown.is_empty() {
                    ui.add(Label::new("No emoji is called that.").wrap());
                }
                let height = list_height(ui, if screen.x < PHONE_MAX_WIDTH { 520.0 } else { 300.0 } + if toned { 70.0 } else { 0.0 });
                let list = ScrollArea::vertical().id_salt(("emoji", picker.group.map(|group| group as u8), looked_for)).max_height(height);
                let grid = list.min_scrolled_height(height).auto_shrink([false, true]).show(ui, |ui| self.emojis.grid_ui(ui, &shown));
                let (pressed, on) = grid.inner;
                chosen = pressed;
                // A screen reader hears the name from the button itself.
                ui.label(on.map_or("", |emoji| emoji.name()));
                if !has_font {
                    ui.add(small(ui, "This device has no emoji font, so they are boxes here. Others see them.").wrap());
                }
                close = ui.button("Close").clicked();
            });
        });
        if let Some(emoji) = chosen {
            self.emojis.used(emoji);
            match (picker.reaction_to, Reaction::of_emoji(emoji.as_str())) {
                (Some((room, target)), Some(reaction)) => {
                    let on = !reacts(self.reactions.get(&room).and_then(|messages| messages.get(&target)), reaction, &self.email);
                    self.actions.push(Action::Room(Command::React { room, target, reaction, on }));
                    self.done_with(target);
                }
                _ => self.format_bar.put(emoji.as_str().to_owned()),
            }
        } else if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            self.focus_to = Some(picker.reaction_to.map_or(Return::Emoji, |(_, message)| Return::MoreReactions(message)));
        } else {
            self.emojis.picker = Some(picker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(words: &str) -> Vec<&'static str> {
        found(words).map(Emoji::name).collect()
    }

    #[test]
    fn one_is_found_by_its_name_and_by_its_short_name_elsewhere() {
        assert!(names("Red Heart").contains(&"red heart"));
        assert!(names("boom").contains(&"collision"), "as it is written elsewhere: :boom:");
        assert_eq!(names(":boom:"), names("boom"));
        assert!(names("no such thing").is_empty());
    }

    /// The server takes each that can be chosen, also by an older app's list of blocks.
    #[test]
    fn every_one_can_be_a_reaction() {
        let toned = |emoji: &'static Emoji| emoji.skin_tones().into_iter().flatten();
        let all = emojis::iter().flat_map(|emoji| std::iter::once(emoji).chain(toned(emoji)));
        let refused: Vec<&str> = all.map(Emoji::as_str).filter(|emoji| Reaction::of_emoji(emoji).is_none()).collect();
        assert!(refused.is_empty(), "{refused:?}");
    }

    #[test]
    fn the_parts_of_a_text_that_are_emoji() {
        // A heart, one on fire, and a 1 in a box have signs of their own in Inter; without the sign after them they are text.
        let heart = "\u{2764}\u{FE0F}";
        let text = format!("I {heart}\u{200D}\u{1F525}{heart} it \u{2764} 1 1\u{FE0F}\u{20E3}");
        let found = runs(&text);
        assert_eq!(found.iter().map(|(_, part)| *part).collect::<String>(), text);
        let emoji: Vec<&str> = found.iter().filter(|(is, _)| *is).map(|(_, part)| *part).collect();
        assert_eq!(emoji, [format!("{heart}\u{200D}\u{1F525}{heart}"), "1\u{FE0F}\u{20E3}".to_owned()]);
    }

    #[test]
    fn those_used_lately_are_there_once_and_not_without_end() {
        let mut emojis = Emojis::default();
        let some: Vec<_> = emojis::iter().take(LATELY + 5).collect();
        some.iter().for_each(|emoji| emojis.used(emoji));
        emojis.used(some[10]);
        assert_eq!((emojis.lately.len(), emojis.lately[0]), (LATELY, some[10]));
        assert_eq!(emojis.lately.iter().filter(|emoji| **emoji == some[10]).count(), 1);
    }
}
