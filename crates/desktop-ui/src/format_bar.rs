//! Formatting the message being written (T475): the buttons over the message box and their keys. Both only write the marks
//! that `markup` reads, so what they do can be typed as well, and the draft stays plain text.
//!
//! `change` does one of them to what is selected, and undoes it where it is done already. The rest is the window's side:
//! the Format button, the row it opens, and the keys. Called by `lib.rs` (the message box, the box of a thread) and
//! `go_to` (the list of the keys).

use std::ops::Range;

use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{Button, Context, Id, Key, KeyboardShortcut, Modifiers, ScrollArea, Ui};

use crate::markup::{ANNOUNCEMENT, FENCE, Kind, TITLE, is_fence, list_mark, title_mark};
use crate::mentions::Field;
use crate::{Window, go_to};

/// What can be done to the words that are selected, or to the lines they are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Bold,
    Italic,
    Struck,
    Code,
    Link,
    Title,
    Announcement,
    Bullets,
    Numbers,
    Quote,
    CodeBlock,
}

impl How {
    pub const ALL: [Self; 11] = [
        Self::Bold,
        Self::Italic,
        Self::Struck,
        Self::Code,
        Self::Link,
        Self::Title,
        Self::Announcement,
        Self::Bullets,
        Self::Numbers,
        Self::Quote,
        Self::CodeBlock,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bold => "Bold",
            Self::Italic => "Italic",
            Self::Struck => "Strikethrough",
            Self::Code => "Code",
            Self::Link => "Link",
            Self::Title => "Title",
            Self::Announcement => "Announcement",
            Self::Bullets => "Bulleted list",
            Self::Numbers => "Numbered list",
            Self::Quote => "Quote",
            Self::CodeBlock => "Code block",
        }
    }

    fn key(self) -> Option<Key> {
        KEYS.into_iter().find(|(_, how)| *how == self).map(|(key, _)| key)
    }
}

/// With Ctrl, or Cmd on a Mac.
const KEYS: [(Key, How); 3] = [(Key::B, How::Bold), (Key::I, How::Italic), (Key::E, How::Code)];

/// The keys as this computer writes them, and what they do, for the list of all keys.
pub(crate) fn keys(ctx: &Context) -> [(String, String); 3] {
    KEYS.map(|(key, how)| (shortcut(ctx, key), format!("{} in the message", how.label())))
}

fn shortcut(ctx: &Context, key: Key) -> String {
    ctx.format_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, key))
}

/// Do `how` to the bytes `selected` of `text`, or take it off again (a link stays one). Returns what is selected then.
pub fn change(text: &mut String, selected: Range<usize>, how: How) -> Range<usize> {
    match how {
        How::Bold => words(text, selected, "**"),
        How::Italic => words(text, selected, "_"),
        How::Struck => words(text, selected, "~~"),
        How::Code => words(text, selected, "`"),
        How::Link => link(text, selected),
        How::Title | How::Announcement | How::Bullets | How::Numbers | How::Quote => lines(text, selected, how),
        How::CodeBlock => code_block(text, selected),
    }
}

/// The bytes of the lines that `selected` is on.
fn whole_lines(text: &str, selected: &Range<usize>) -> Range<usize> {
    let start = text[..selected.start].rfind('\n').map_or(0, |end| end + 1);
    let end = text[selected.end..].find('\n').map_or(text.len(), |end| selected.end + end);
    start..end
}

/// The words of `selected`, a range for each line: without the mark of a list or a quote and without spaces around them.
fn parts(text: &str, selected: &Range<usize>) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut start = selected.start;
    for line in text[selected.clone()].split('\n') {
        let end = start + line.len();
        let at_start = start == 0 || text[..start].ends_with('\n');
        let words = start + if at_start { line_mark(line) } else { 0 };
        let inside = &text[words..end];
        let from = words + inside.len() - inside.trim_start().len();
        if !inside.trim().is_empty() {
            parts.push(from..from + inside.trim().len());
        }
        start = end + 1;
    }
    parts
}

/// The bytes before the words of a line.
fn line_mark(line: &str) -> usize {
    if line.starts_with("> ") { 2 } else { title_mark(line).map(|(_, end)| end).or_else(|| list_mark(line).map(|mark| mark.end)).unwrap_or(0) }
}

/// Whether `mark` at the byte `at` can begin or end something: `_` in a name and `*` between numbers do not.
fn counts(text: &str, at: usize, mark: &str) -> bool {
    let (before, after) = (text[..at].chars().next_back(), text[at + mark.len()..].chars().next());
    let letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let space = |c: Option<char>| c.is_none_or(char::is_whitespace);
    let in_a_word = letter(before) && letter(after);
    let by_itself = space(before) && space(after);
    !by_itself && (mark != "_" || !in_a_word)
}

/// Where `mark` begins and ends something on the line that `words` is on.
fn pairs(text: &str, words: &Range<usize>, mark: &str) -> Vec<(usize, usize)> {
    let line = whole_lines(text, words);
    let from = line.start + line_mark(&text[line.clone()]);
    let found: Vec<usize> = if mark == "*" {
        // One star, or the one beside the two of bold words.
        let mut stars = Vec::new();
        let mut at = from;
        while let Some(next) = text[at..line.end].find('*') {
            let start = at + next;
            let run = text[start..line.end].bytes().take_while(|byte| *byte == b'*').count();
            if run % 2 == 1 {
                stars.push(if stars.len() % 2 == 0 { start + run - 1 } else { start });
            }
            at = start + run;
        }
        stars
    } else {
        text[from..line.end].match_indices(mark).map(|(at, _)| from + at).collect()
    };
    let found: Vec<usize> = found.into_iter().filter(|at| counts(text, *at, mark)).collect();
    found.as_chunks().0.iter().map(|[open, close]| (*open, *close)).collect()
}

/// The pieces of `words` that can get `mark`. Marks do not cross each other, so words that end within other formatting are
/// cut where that begins or ends, and code goes whole. Marks at the ends that were selected too are left out.
fn pieces(text: &str, mut words: Range<usize>, mark: &str) -> Vec<Range<usize>> {
    if mark != "`" {
        for (open, close) in pairs(text, &words, "`") {
            if open < words.end && words.start <= close {
                words = words.start.min(open)..words.end.max(close + 1);
            }
        }
    }
    let same = |other: &str| other == mark || (mark, other) == ("_", "*");
    // The bytes of each mark that is cut out.
    let mut cuts: Vec<Range<usize>> = Vec::new();
    for other in ["**", "~~", "_", "*"].into_iter().filter(|other| !same(other)) {
        for (open, close) in pairs(text, &words, other) {
            let (open, close) = (open..open + other.len(), close..close + other.len());
            let within = open.start >= words.start && close.end <= words.end;
            let all = open.start == words.start && close.end == words.end;
            if all || !within {
                cuts.extend([open, close].into_iter().filter(|mark| words.start < mark.end && mark.start < words.end));
            }
        }
    }
    cuts.sort_by_key(|cut| cut.start);
    cuts.push(words.end..words.end);
    let mut pieces = Vec::new();
    let mut start = words.start;
    for cut in cuts {
        if start < cut.start {
            pieces.push(start..cut.start);
        }
        start = start.max(cut.end);
    }
    // What is left at the ends of a piece: spaces, stars and the like that stand by themselves, and marks of the same kind.
    let alone = |word: &str| word.trim().chars().all(|c| "*_~`".contains(c));
    let trimmed = |piece: &Range<usize>| {
        let inside = text.get(piece.clone()).unwrap_or_default();
        let front: usize = inside.split_inclusive(' ').take_while(|word| alone(word)).map(str::len).sum();
        let words = inside[front..].trim_end();
        let back: usize = words.rsplit(' ').take_while(|word| alone(word)).map(|word| word.len() + 1).sum();
        let words = words[..words.len().saturating_sub(back)].trim_end();
        let start = piece.start + front + words.len() - words.trim_start().len();
        start..start + words.trim_start().len()
    };
    for piece in &mut pieces {
        *piece = trimmed(piece);
        for own in ["**", "~~", "_", "*", "`"].into_iter().filter(|own| same(own)) {
            for at in pairs(text, piece, own).into_iter().flat_map(|(open, close)| [open, close]) {
                let end = at + own.len();
                if at <= piece.start && piece.start < end {
                    piece.start = end;
                }
                if at < piece.end && piece.end <= end {
                    piece.end = at;
                }
            }
        }
        *piece = trimmed(piece);
    }
    pieces.retain(|piece| !piece.is_empty());
    pieces
}

/// The pair of `mark` that `words` stand in.
fn pair_around(text: &str, words: &Range<usize>, mark: &str) -> Option<(usize, usize)> {
    pairs(text, words, mark).into_iter().find(|(open, close)| open + mark.len() <= words.start && words.end <= *close)
}

fn words(text: &mut String, selected: Range<usize>, mark: &'static str) -> Range<usize> {
    let parts: Vec<Range<usize>> = parts(text, &selected).into_iter().flat_map(|words| pieces(text, words, mark)).collect();
    let (Some(first), Some(last)) = (parts.first().map(|words| words.start), parts.last().map(|words| words.end)) else {
        return at_cursor(text, selected.end, mark);
    };
    // Italic is written with `_`, and with `*` where that would not count: in the middle of a word.
    let written: &[&str] = if mark == "_" { &["_", "*"] } else { &[mark] };
    let around = |text: &str, words: &Range<usize>| {
        written.iter().find_map(|mark| pair_around(text, words, mark).map(|(open, close)| [open..open + mark.len(), close..close + mark.len()]))
    };
    let had: Vec<_> = parts.iter().map(|words| around(text, words)).collect();
    if had.iter().all(Option::is_some) {
        let now = take_out(text, had.into_iter().flatten().flatten().collect());
        return now(first)..now(last);
    }
    // The first byte of what is selected then, and how many bytes come after it.
    let (mut start, mut behind) = (first, None);
    // From the last piece on, so that the ranges before it stay right.
    for (words, had) in parts.into_iter().zip(had).rev() {
        let now = if had.is_some() { words } else { put_on(text, &words, written) };
        start = now.start;
        behind.get_or_insert(text.len() - now.end);
    }
    start..text.len() - behind.unwrap_or_default()
}

/// Put one of `written` around `words`, and around what they stand in that has it already. Returns where the words are then.
fn put_on(text: &mut String, words: &Range<usize>, written: &[&str]) -> Range<usize> {
    let had: Vec<Range<usize>> =
        written.iter().flat_map(|mark| pairs(text, words, mark).into_iter().map(|(open, close)| open..close + mark.len())).collect();
    let length = written.first().map_or(0, |mark| mark.len());
    let mut all = words.clone();
    for pair in &had {
        if [words.start, words.end].iter().any(|at| pair.start + length <= *at && at + length <= pair.end) {
            all = all.start.min(pair.start)..all.end.max(pair.end);
        }
    }
    let mut gone: Vec<Range<usize>> = had.iter().flat_map(|pair| [pair.start..pair.start + length, pair.end - length..pair.end]).collect();
    gone.retain(|mark| all.start <= mark.start && mark.end <= all.end);
    let letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let in_a_word = letter(text[..all.start].chars().next_back()) || letter(text[all.end..].chars().next());
    let mark = if in_a_word { written.last() } else { written.first() }.copied().unwrap_or_default();
    let now = take_out(text, gone);
    text.insert_str(now(all.end), mark);
    text.insert_str(all.start, mark);
    now(words.start) + length..now(words.end) + length
}

/// Take the bytes of `gone` out of `text`. Returns where a byte of it is then.
fn take_out(text: &mut String, mut gone: Vec<Range<usize>>) -> impl Fn(usize) -> usize + use<> {
    gone.sort_by_key(|mark| mark.start);
    gone.dedup();
    for mark in gone.iter().rev() {
        text.replace_range(mark.clone(), "");
    }
    move |at| at - gone.iter().filter(|mark| mark.start < at).map(Range::len).sum::<usize>()
}

/// Nothing is selected: marks for what is typed next, or on past the marks the words before are in.
fn at_cursor(text: &mut String, at: usize, mark: &'static str) -> Range<usize> {
    let letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let stars = |mut around: std::str::Chars<'_>, back: bool| {
        std::iter::from_fn(|| if back { around.next_back() } else { around.next() }).take_while(|c| *c == '*').count() % 2 == 1
    };
    let (before, after) = (&text[..at], &text[at..]);
    let mark = match mark {
        "_" if stars(after.chars(), false) || letter(before.chars().next_back()) && !after.starts_with('_') || letter(after.chars().next()) => "*",
        mark => mark,
    };
    let here = after.starts_with(mark) && (mark != "*" || stars(after.chars(), false));
    if here && before.ends_with(mark) {
        text.replace_range(at - mark.len()..at + mark.len(), "");
        return at - mark.len()..at - mark.len();
    }
    if !here || pair_around(text, &(at..at), mark).is_none() {
        text.insert_str(at, &mark.repeat(2));
    }
    at + mark.len()..at + mark.len()
}

fn link(text: &mut String, selected: Range<usize>) -> Range<usize> {
    const START: &str = "https://";
    let words = parts(text, &selected).into_iter().next().unwrap_or(selected.end..selected.end);
    let chosen = text[words.clone()].to_owned();
    if ["http://", "https://"].iter().any(|scheme| chosen.starts_with(scheme)) {
        // The address is there; its words are still to be written.
        text.replace_range(words.clone(), &format!("[]({chosen})"));
        return words.start + 1..words.start + 1;
    }
    text.replace_range(words.clone(), &format!("[{chosen}]({START})"));
    if chosen.is_empty() {
        return words.start + 1..words.start + 1;
    }
    let address = words.end + 3;
    address..address + START.len()
}

fn lines(text: &mut String, selected: Range<usize>, how: How) -> Range<usize> {
    let all = whole_lines(text, &selected);
    let was: Vec<&str> = text[all.clone()].split('\n').collect();
    let only = was.len() == 1;
    // An empty line between the items of a list stays one.
    let counts = |line: &str| only || how == How::Quote || !line.trim().is_empty();
    let has = |line: &str| match how {
        How::Quote => line.starts_with('>'),
        How::Title => title_mark(line).is_some_and(|(kind, _)| kind == Kind::Title),
        How::Announcement => title_mark(line).is_some_and(|(kind, _)| kind == Kind::Announcement),
        _ => list_mark(line).is_some_and(|mark| line[mark].starts_with(['-', '*']) == (how == How::Bullets)),
    };
    let take_off = was.iter().filter(|line| counts(line)).all(|line| has(line));
    let mut number = 0;
    let new: Vec<String> = was
        .iter()
        .map(|line| {
            if !counts(line) {
                return (*line).to_owned();
            }
            if matches!(how, How::Title | How::Announcement) {
                // A title is nothing else: not an item, a quote or the other kind.
                let mark = match how {
                    _ if take_off => "",
                    How::Announcement => ANNOUNCEMENT,
                    _ => TITLE,
                };
                return format!("{mark}{}", &line[line_mark(line)..]);
            }
            let line = &title_mark(line).map_or(*line, |(_, end)| &line[end..]);
            if how == How::Quote {
                let words = line.strip_prefix('>').map(|words| words.strip_prefix(' ').unwrap_or(words));
                return if take_off { words.unwrap_or(line).to_owned() } else { words.map_or_else(|| format!("> {line}"), |_| (*line).to_owned()) };
            }
            let mark = list_mark(line);
            let indent = mark.as_ref().map_or(line.len() - line.trim_start_matches(' ').len(), |mark| mark.start);
            let words = &line[mark.map_or(indent, |mark| mark.end)..];
            number += 1;
            match how {
                _ if take_off => format!("{}{words}", &line[..indent]),
                How::Numbers => format!("{}{number}. {words}", &line[..indent]),
                _ => format!("{}- {words}", &line[..indent]),
            }
        })
        .collect();
    let new = new.join("\n");
    text.replace_range(all.clone(), &new);
    let end = all.start + new.len();
    if selected.is_empty() {
        let at = end - (all.end - selected.end).min(new.len());
        return at..at;
    }
    all.start..end
}

fn code_block(text: &mut String, selected: Range<usize>) -> Range<usize> {
    let all = whole_lines(text, &selected);
    let mut open: Option<Range<usize>> = None;
    let mut start = 0;
    for line in text.split('\n') {
        let here = start..start + line.len();
        start = here.end + 1;
        match open.take() {
            None => open = is_fence(line).then_some(here),
            Some(first) if line.trim() != FENCE => open = Some(first),
            Some(first) if first.start <= all.end && all.start <= here.end => {
                // The two lines go, each with one line break.
                let inside = first.end + 1..here.start.max(first.end + 2) - 1;
                let was = first.end + 1 - first.start;
                let kept = |at: usize| at.clamp(inside.start, inside.end) - was;
                let now = kept(selected.start)..kept(selected.end);
                text.replace_range(inside.end..here.end, "");
                text.replace_range(first.start..inside.start, "");
                return now;
            }
            Some(_) => {}
        }
    }
    text.insert_str(all.end, &format!("\n{FENCE}"));
    text.insert_str(all.start, &format!("{FENCE}\n"));
    let moved = FENCE.len() + 1;
    selected.start + moved..selected.end + moved
}

/// The buttons over the message box.
#[derive(Default)]
pub(crate) struct FormatBar {
    pub(crate) open: bool,
    /// What was selected when the box last had the focus, and its text then: egui forgets it with the focus, which a button
    /// takes.
    kept: Option<(String, Range<usize>)>,
    /// The button that was pressed. It is done in the next frame, where the key that pressed it cannot reach the box.
    next: Option<How>,
    /// Words to write into the box, once no dialog is over it: until then it cannot have the focus.
    words: Option<String>,
}

impl FormatBar {
    /// Write `words` into the message box, where its cursor was or over what was selected.
    pub(crate) fn put(&mut self, words: String) {
        self.words = Some(words);
    }

    /// The button that shows and hides the others.
    pub(crate) fn button_ui(&mut self, ui: &mut Ui) {
        let button = ui.add(Button::selectable(self.open, "Format").frame_when_inactive(true));
        if button.clicked() {
            self.open = !self.open;
        }
        if button.gained_focus() {
            button.scroll_to_me(None);
        }
    }
}

/// The bytes that are selected in the box `id`, whose text is `text`; the end of it before anyone wrote there.
fn selection(ctx: &Context, id: Id, text: &str) -> Range<usize> {
    let byte = |at: CCursor| text.char_indices().nth(at.index.into()).map_or(text.len(), |(byte, _)| byte);
    let range = TextEditState::load(ctx, id).and_then(|state| state.cursor.char_range());
    range.map_or(text.len()..text.len(), |range| {
        let (one, other) = (byte(range.primary), byte(range.secondary));
        one.min(other)..one.max(other)
    })
}

impl Window {
    /// Forget where the text cursor of the box `id` was, if a message was just put into it: without a place it is at the
    /// end. Call before the box is drawn.
    pub(crate) fn cursor_to_end(&mut self, ctx: &Context, field: Field, id: Id) {
        if self.write_after.take_if(|at| *at == field).is_some() {
            TextEditState::default().store(ctx, id);
        }
    }

    /// Remember what is selected in the message box, `id`. Call after it is drawn.
    pub(crate) fn keep_selection(&mut self, ctx: &Context, id: Id) {
        if ctx.memory(|memory| memory.has_focus(id)) {
            self.format_bar.kept = Some((self.draft.clone(), selection(ctx, id, &self.draft)));
        }
    }

    /// Format what is selected in the box `id`, which has the focus afterwards.
    fn format(&mut self, ctx: &Context, field: Field, id: Id, how: How) {
        self.change_text(ctx, field, id, |text, selected| change(text, selected, how));
    }

    /// Have `change` change the text of the box `id` and say what is selected then. The box has the focus afterwards.
    fn change_text(&mut self, ctx: &Context, field: Field, id: Id, change: impl FnOnce(&mut String, Range<usize>) -> Range<usize>) {
        let kept = self.format_bar.kept.take().filter(|(text, _)| field == Field::Composer && *text == self.draft);
        let text = self.mention_text(field);
        let selected = kept.map_or_else(|| selection(ctx, id, text), |(_, selected)| selected);
        let now = change(text, selected);
        let character = |byte: usize| CCursor::new(text.get(..byte).unwrap_or(text).chars().count());
        let mut state = TextEditState::load(ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::two(character(now.start), character(now.end))));
        state.store(ctx, id);
        // At once: drawn without the focus, the box would forget what is selected.
        ctx.memory_mut(|memory| memory.request_focus(id));
    }

    /// Take the keys of the formatting pressed in the box `id`. Call before the box is drawn.
    pub(crate) fn format_keys(&mut self, ui: &mut Ui, field: Field, id: Id) {
        if !ui.memory(|memory| memory.has_focus(id)) {
            return;
        }
        let pressed = ui.input_mut(|input| KEYS.into_iter().find(|(key, _)| go_to::take(input, Modifiers::COMMAND, *key)));
        if let Some((_, how)) = pressed {
            self.format(&ui.ctx().clone(), field, id, how);
        }
    }

    /// The buttons over the message box, while they are open.
    pub(crate) fn format_ui(&mut self, ui: &mut Ui, id: Id, phone: bool) {
        if let Some(how) = self.format_bar.next.take() {
            self.format(&ui.ctx().clone(), Field::Composer, id, how);
        }
        let covered = ui.memory(|memory| memory.top_modal_layer().is_some());
        if covered && self.format_bar.words.is_some() {
            ui.ctx().request_repaint();
        } else if let Some(words) = self.format_bar.words.take() {
            self.change_text(&ui.ctx().clone(), Field::Composer, id, |text, selected| {
                text.replace_range(selected.clone(), &words);
                let end = selected.start + words.len();
                end..end
            });
        }
        if !self.format_bar.open {
            return;
        }
        let mut chosen = None;
        let mut buttons = |ui: &mut Ui| {
            for how in How::ALL {
                let button = ui.button(how.label());
                if button.clicked() {
                    chosen = Some(how);
                }
                if button.gained_focus() {
                    button.scroll_to_me(None);
                }
                if let Some(key) = how.key().filter(|_| !phone) {
                    button.on_hover_text(shortcut(ui.ctx(), key));
                }
            }
        };
        if phone {
            // One row that is moved with a finger: several would leave no room for the conversation over a keyboard.
            ScrollArea::horizontal().id_salt("crewcraft-format").show(ui, |ui| ui.horizontal(buttons));
        } else {
            ui.horizontal_wrapped(&mut buttons);
        }
        if chosen.is_some() {
            self.format_bar.next = chosen;
            ui.ctx().request_repaint();
        }
    }
}
