//! Quote replies in the window (task T342b, docs/REQUIREMENTS.md "Quote replies").
//!
//! Owns: what each quote reply shows of the message it quotes, and which message the composer of each room is quoting.
//! Called by: the window (`lib.rs`), which draws the conversation and the composer around it. Calls: `text`.

use std::collections::{BTreeMap, HashMap};

use crewcraft_client_core::room_view::{QuoteLine, Quoted};
use crewcraft_ui_model::FeedRow;
use egui::{Button, RichText, Ui};

use crate::{MessageAction, Return, Window, author_text, focus_if, message_text, or_attachments};

/// The most characters of a quoted message that are shown.
const MAX_SHOWN: usize = 140;

#[derive(Default)]
pub(crate) struct Quotes {
    /// Whether the server takes quote replies.
    pub(crate) offered: bool,
    /// Each room's quotes, by the quote reply's cursor.
    shown: HashMap<String, BTreeMap<u64, Block>>,
    /// The message each room's composer is quoting.
    pub(crate) writing: HashMap<String, u64>,
}

/// What stands above a quote reply's own words.
#[derive(Clone)]
pub(crate) struct Block {
    of: u64,
    /// `None` once the quoted message was deleted.
    line: Option<String>,
}

impl Quotes {
    pub(crate) fn set(&mut self, room: String, quotes: Vec<(u64, QuoteLine)>) {
        let blocks = quotes.into_iter().map(|(cursor, quote)| {
            let line = match quote.says {
                Quoted::Text(text) => Some(line(&quote.author, or_attachments(&text))),
                Quoted::Edited(html) => Some(line(&quote.author, &message_text(&html))),
                Quoted::Gone => None,
            };
            (cursor, Block { of: quote.of, line })
        });
        self.shown.insert(room, blocks.collect());
    }

    pub(crate) fn in_room(&self, room: &str) -> BTreeMap<u64, Block> {
        self.shown.get(room).cloned().unwrap_or_default()
    }

    pub(crate) fn forget(&mut self, room: &str) {
        self.shown.remove(room);
    }
}

/// Who wrote what, on one line.
pub(crate) fn line(author: &str, text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let start: String = words.chars().take(MAX_SHOWN).collect();
    let more = if start.len() < words.len() { "..." } else { "" };
    format!("{}: {start}{more}", author_text(author))
}

/// The quote above a message's own words: a control that shows the quoted message in the conversation.
pub(crate) fn block_ui(ui: &mut Ui, block: &Block) -> Option<MessageAction> {
    match &block.line {
        Some(line) => {
            let quote = ui.add(Button::new(RichText::new(format!("Quoting {line}")).small()).wrap());
            quote.on_hover_text("Show the quoted message").clicked().then_some(MessageAction::OpenQuoted(block.of))
        }
        None => {
            ui.label(RichText::new("The quoted message was deleted.").small().italics());
            None
        }
    }
}

impl Window {
    /// The message the composer of `room` is quoting (T342b).
    pub fn quoting(&self, room: &str) -> Option<u64> {
        self.quotes.writing.get(room).copied()
    }

    /// Quote the message at `cursor` in the next message, with focus in the composer to write it.
    pub(crate) fn start_quote(&mut self, room: &str, cursor: u64) {
        self.quotes.writing.insert(room.to_owned(), cursor);
        if self.editing.take().is_some() {
            self.back_to_draft(room);
        }
        self.selected_message = None;
        self.focus_to = Some(Return::Composer);
    }

    /// Quote nothing after all, with focus back on the message; what was written stays.
    pub(crate) fn cancel_quote(&mut self, room: &str) {
        self.focus_to = self.quotes.writing.remove(room).map(Return::Message);
    }

    /// Show the quoted message at `cursor` in the conversation, and give it focus when it is there already.
    pub(crate) fn open_quoted(&mut self, room: &str, cursor: u64) {
        self.open_message(room, cursor);
        if self.opening.is_none() {
            self.focus_to = Some(Return::Message(self.parent_of(room, cursor).unwrap_or(cursor)));
        }
    }

    /// Above the composer: what the next message will quote, and Cancel quote.
    pub(crate) fn quoting_ui(&mut self, ui: &mut Ui, room: &str) {
        let Some(of) = self.quoting(room) else { return };
        let quoted = self.feeds.get(room).into_iter().flatten().find_map(|row| match row {
            FeedRow::Message { cursor, author, html, .. } if *cursor == of => Some(line(author, &message_text(html))),
            _ => None,
        });
        let not_loaded = || self.stale.contains(room) || self.unloaded.get(room).is_some_and(|ranges| ranges.iter().any(|range| range.contains(of)));
        let quoted = match quoted {
            Some(quoted) => format!("Quoting {quoted}"),
            None if not_loaded() => "Quoting a message that is not loaded.".to_owned(),
            None => {
                self.quotes.writing.remove(room);
                return self.announce("The message you were quoting was deleted, so your message quotes nothing now.".to_owned());
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(quoted);
            if ui.button("Cancel quote").clicked() {
                self.cancel_quote(room);
            }
        });
    }

    /// Focus the composer, if that is where focus goes.
    pub(crate) fn focus_composer(&mut self, composer: &egui::Response) {
        focus_if(&mut self.focus_to, Return::Composer, composer);
        self.go_to.in_composer = composer.has_focus();
    }
}
