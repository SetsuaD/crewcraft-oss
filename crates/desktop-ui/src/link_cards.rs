//! Cards under messages that say what is behind a link (task T579, REQUIREMENTS 2.1): the title of the page, what it says of
//! itself, and its site. The server looked; the app says so with `Update::LinkCards`.
//!
//! Owns: how a card is drawn. Called by `lib.rs` where it draws a message. A card is one control, a link: pressing it opens the
//! page as pressing the link in the message does.

use egui::text::LayoutJob;
use egui::{Button, Color32, FontId, Role, TextFormat, TextStyle, Ui};

/// What is behind a link in a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkCard {
    pub address: String,
    pub title: String,
    /// What the page is about; often empty.
    pub text: String,
}

/// How much of the text is shown, in characters.
const SHOWN: usize = 160;

/// The site of `address`, which the page cannot say otherwise.
fn site(address: &str) -> &str {
    let after = address.split_once("://").map_or(address, |(_, after)| after);
    after.split(['/', '?', '#']).next().unwrap_or(after)
}

/// Draw `card`; whether it was pressed.
pub(crate) fn card_ui(ui: &mut Ui, card: &LinkCard) -> bool {
    let mut text: String = card.text.chars().take(SHOWN).collect();
    if text.len() < card.text.len() {
        // Up to a whole word, in scripts that have spaces.
        text.truncate(text.rfind(' ').unwrap_or(text.len()));
        text.push('…');
    }
    let words: Vec<&str> = [card.title.as_str(), &text, site(&card.address)].into_iter().filter(|words| !words.is_empty()).collect();
    let mut job = LayoutJob::default();
    for (at, words) in words.iter().enumerate() {
        let font: FontId = if at == 0 { &TextStyle::Button } else { &TextStyle::Small }.resolve(ui.style());
        let line = if at == 0 { (*words).to_owned() } else { format!("\n{words}") };
        job.append(&line, 0.0, TextFormat { font_id: font, color: Color32::PLACEHOLDER, ..TextFormat::default() });
    }
    let button = ui.add(Button::new(job).wrap());
    let label = words.join(", ");
    ui.ctx().accesskit_node_builder(button.id, |node| {
        node.set_role(Role::Link);
        node.set_label(label);
    });
    if button.gained_focus() {
        button.scroll_to_me(None);
    }
    button.clicked()
}
