//! What is behind the links in the open room's messages (task T579), as the app's worker keeps it.
//!
//! Owns: which links of a message are asked about, what the server said of each, and which one a message shows a card for.
//! Called by: `worker` (it hands over the lines of the open room, asks what `to_ask` names and tells the window `cards`) and
//! `room_commands` (`links_in`). Calls: `crewcraft-desktop-ui`, which says what is a link where a message is drawn.

use std::collections::{BTreeMap, HashMap};

use crewcraft_client_core::link_previews::{Looked, MAX_ADDRESS, MAX_ASKED};
use crewcraft_client_core::room_view::Shown;
use crewcraft_desktop_ui::link_cards::LinkCard;
use crewcraft_desktop_ui::text::formatted;

/// How many links of one message are asked about.
const MAX_LINKS: usize = 3;
/// How many answers are kept for other rooms.
const MAX_KEPT: usize = 2000;

/// The first links of the message `html` that a server may look behind.
pub fn links_in(html: &str) -> Vec<String> {
    if !html.contains("://") {
        return Vec::new();
    }
    let mut found: Vec<String> = Vec::new();
    for link in formatted(html).links {
        if link.address.starts_with("https://") && link.address.len() <= MAX_ADDRESS && !found.contains(&link.address) && found.len() < MAX_LINKS {
            found.push(link.address);
        }
    }
    found
}

#[derive(Default)]
pub(crate) struct Links {
    /// The open room, and the links of its messages.
    room: String,
    messages: BTreeMap<u64, Vec<String>>,
    said: HashMap<String, Looked>,
    /// What the window was last told of the open room.
    told: Vec<(u64, LinkCard)>,
}

impl Links {
    /// Forget what the last server said.
    pub(crate) fn start_over(&mut self) {
        *self = Self::default();
    }

    /// `room` is open and shows `lines`.
    pub(crate) fn note(&mut self, room: &str, lines: &[Shown]) {
        if self.room != room {
            (self.room, self.told) = (room.to_owned(), Vec::new());
            if self.said.len() > MAX_KEPT {
                self.said.clear();
            }
        }
        let lines = lines.iter().filter_map(|entry| if let Shown::Line(line) = entry { Some(line) } else { None });
        self.messages = lines.map(|line| (line.cursor, links_in(&line.html))).filter(|(_, links)| !links.is_empty()).collect();
    }

    /// What to ask the server now: what it has not said yet, for the newest messages first.
    pub(crate) fn to_ask(&self) -> Vec<String> {
        let mut asked: Vec<String> = Vec::new();
        for address in self.messages.values().rev().flatten() {
            if asked.len() == MAX_ASKED {
                break;
            }
            if matches!(self.said.get(address), None | Some(Looked::Waiting)) && !asked.contains(address) {
                asked.push(address.clone());
            }
        }
        asked
    }

    pub(crate) fn heard(&mut self, asked: Vec<String>, rows: Vec<Looked>) {
        self.said.extend(asked.into_iter().zip(rows));
    }

    /// The room and the cards of its messages, if they are others than the window was told: for each message the first of its
    /// links with something to show, once the server knows of those before it.
    pub(crate) fn news(&mut self) -> Option<(String, Vec<(u64, LinkCard)>)> {
        let card = |links: &Vec<String>| {
            let address = links.iter().find(|link| self.said.get(*link) != Some(&Looked::Nothing))?;
            let Some(Looked::Found(page)) = self.said.get(address) else { return None };
            Some(LinkCard { address: address.clone(), title: page.title.clone(), text: page.text.clone() })
        };
        let cards: Vec<_> = self.messages.iter().filter_map(|(cursor, links)| Some((*cursor, card(links)?))).collect();
        (cards != self.told).then(|| {
            self.told.clone_from(&cards);
            (self.room.clone(), cards)
        })
    }
}
