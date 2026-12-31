//! A team's channel reads as posts, each with its latest replies under it (T535, REQUIREMENTS 2.2 "Channels show posts with
//! threaded replies"). A room of no team stays a conversation in bubbles.
//!
//! Owns: which replies stand under a post, who wrote a post and when above it, and the buttons that open its thread. A
//! message itself is drawn by `bubble_ui` in `lib.rs` for both, and the thread is `thread_ui` there.

use std::collections::BTreeMap;

use crewcraft_ui_model::FeedRow;
use egui::{Button, Id, Ui, UiBuilder};

use super::pictures::SMALL;
use super::{Bubbles, MessageAction, Return, TOUCH_TARGET, author_name_ui, author_text, author_ui, bubble_ui, focus_if, shown_time, small};

/// How many replies stand under a post; the others are read in its thread.
const LATEST: usize = 3;

/// The latest replies to each post, oldest first.
pub(crate) type Latest<'a> = BTreeMap<u64, Vec<&'a FeedRow>>;

pub(crate) fn latest<'a>(rows: &'a [FeedRow], parents: &BTreeMap<u64, u64>) -> Latest<'a> {
    let mut latest = Latest::new();
    for row in rows.iter().rev() {
        if let FeedRow::Message { cursor, .. } = row
            && let Some(parent) = parents.get(cursor)
        {
            let replies = latest.entry(*parent).or_default();
            if replies.len() < LATEST {
                replies.insert(0, row);
            }
        }
    }
    latest
}

/// Who wrote `row`, and when. A message being sent is the person's own.
pub(crate) fn head_ui(ui: &mut Ui, row: &FeedRow, look: &Bubbles<'_>) {
    let (author, sent) = match row {
        FeedRow::Message { cursor, author, .. } => (author.as_str(), look.times.get(cursor)),
        FeedRow::Pending { .. } => (look.me, None),
    };
    ui.scope(|ui| {
        // Nothing here is tapped, so a long address needs no finger's height between its lines.
        ui.spacing_mut().interact_size.y = 0.0;
        ui.horizontal_wrapped(|ui| {
            look.faces.draw(ui, author, author, SMALL);
            author_name_ui(ui, author);
            if let Some(sent) = sent {
                ui.weak(shown_time(look.clock, *sent));
            }
        });
    });
}

/// One row of the conversation, and where its message starts on the screen, below who wrote it. `orphan`: it is a reply
/// whose post is not here.
pub(crate) fn row_ui(
    ui: &mut Ui,
    row: &FeedRow,
    orphan: bool,
    look: &Bubbles<'_>,
    latest: &Latest<'_>,
    focus_to: &mut Option<Return>,
) -> (f32, Option<MessageAction>) {
    if !look.posts {
        author_ui(ui, row, look);
        return (ui.cursor().top(), bubble_ui(ui, row, look, focus_to));
    }
    if !orphan {
        ui.add_space(4.0);
        ui.separator();
    }
    head_ui(ui, row, look);
    let start = ui.cursor().top();
    let reply = Bubbles { reply: true, ..*look };
    let mut action = bubble_ui(ui, row, if orphan { &reply } else { look }, focus_to);
    if let FeedRow::Message { cursor: post, author, .. } = row
        && !orphan
    {
        let replies = latest.get(post).map(Vec::as_slice).unwrap_or_default();
        if !replies.is_empty() || look.answers {
            // A found reply is shown in its thread, and its post is what comes into view here.
            let reply = Bubbles { focus: None, ..reply };
            ui.indent(("replies", post), |ui| action = replies_ui(ui, *post, author, replies, &reply, focus_to).or(action.take()));
        }
    }
    (start, action)
}

/// What stands under the post of `author` at `post`: the way to replies that are not here, the latest ones, and Reply.
fn replies_ui(
    ui: &mut Ui,
    post: u64,
    author: &str,
    replies: &[&FeedRow],
    look: &Bubbles<'_>,
    focus_to: &mut Option<Return>,
) -> Option<MessageAction> {
    let mut action = None;
    let whose = author_text(author);
    let count = look.replies.get(&post).copied().unwrap_or_default();
    if count > replies.len() {
        let text = format!("All {count} replies");
        let name = format!("{text} to {whose}");
        action = thread_button(ui, small(ui, text), name, (look.window, post), Return::Replies(post), focus_to);
    }
    for reply in replies {
        head_ui(ui, reply, look);
        action = bubble_ui(ui, reply, look, focus_to).or(action.take());
    }
    if look.answers {
        let high = if ui.spacing().interact_size.y < TOUCH_TARGET { 0.0 } else { TOUCH_TARGET };
        let button = Button::new("Reply").min_size(egui::vec2(0.0, high));
        action = thread_button(ui, button, format!("Reply to {whose}"), (look.window, post), Return::Answer(post), focus_to).or(action.take());
    }
    action
}

/// A button that opens the thread of `post`, which a screen reader calls `name`. Focus comes back to it as `opener`.
fn thread_button(
    ui: &mut Ui,
    button: Button<'_>,
    name: String,
    (window, post): (u64, u64),
    opener: Return,
    focus_to: &mut Option<Return>,
) -> Option<MessageAction> {
    // An id of its own keeps the keyboard on the button when a reply comes in above it.
    let id = Id::unique(("crewcraft-post", window, post, opener == Return::Answer(post)));
    let button = ui.scope_builder(UiBuilder::new().scope_id(id), |ui| ui.add(button)).inner;
    ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(name));
    focus_if(focus_to, opener, &button);
    button.clicked().then_some(MessageAction::OpenThread(post, opener))
}
