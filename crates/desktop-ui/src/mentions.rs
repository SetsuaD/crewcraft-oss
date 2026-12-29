//! Mentions in the window (T442, T520): the people and groups offered while one is written, and the words that name the
//! reader.
//!
//! Owns: the row of people and groups over the message box and over a thread's reply box. Called by `lib.rs`. What a mention is and
//! whom it names is `crewcraft_proto::mention`, the server's own rule, so that a name put in here is one the server knows.
//!
//! Keyboard: the box keeps the focus while someone writes. Enter takes the first person as long as what is written names
//! nobody yet; Up or Down moves the focus to the people, and Esc puts them away until another mention is started.

use std::collections::{BTreeSet, HashMap};

use crewcraft_proto::members::Members;
use crewcraft_proto::mention::{self, EVERYONE};
use crewcraft_proto::people_groups::Group;
use crewcraft_ui_model::Command;
use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{Context, Id, Key, Modifiers, RichText, Ui};

use crate::{Action, Return, Window, live_label};

/// The text box a mention is written in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    Composer,
    Thread,
}

/// How many places in the row the groups that fit get, however many people do.
const GROUP_PLACES: usize = 2;

/// The people that can be mentioned, and the mention being written.
#[derive(Default)]
pub(crate) struct Picker {
    /// Whether the server says who is in a room and knows every mention this puts in.
    pub(crate) offered: bool,
    /// Who is in each room, as last heard.
    people: HashMap<String, People>,
    /// The groups with people in each room, as last heard (T520).
    groups: HashMap<String, Vec<Group>>,
    /// The names of the groups the reader is in, as last heard.
    pub(crate) mine: BTreeSet<String>,
    writing: Option<Writing>,
    /// The mention whose people were put away: its box, room and first byte.
    away: Option<(Field, String, usize)>,
}

struct People {
    addresses: Vec<String>,
    /// The room has others too.
    more: bool,
}

struct Writing {
    field: Field,
    room: String,
    /// The byte its `@` is at.
    start: usize,
    /// The buttons drawn for it in the pass `drawn`, and how tall they were.
    buttons: Vec<Id>,
    drawn: u64,
    height: f32,
}

/// Someone or a group to mention: what the button says, and the name it puts in.
struct Offer {
    label: String,
    name: String,
}

impl People {
    /// Whom `name` names here.
    fn named(&self, name: &str) -> Vec<&str> {
        mention::resolve([name.to_lowercase()], &self.addresses)
    }

    /// The shortest name that names only `address`, where `groups` have their names; `None` when no mention can.
    fn name_of(&self, address: &str, groups: &[Group]) -> Option<String> {
        let local = address.split_once('@').map(|(local, _)| local);
        // Others in the room, whom this list leaves out, may share the short name.
        let taken = |local: &str| local.eq_ignore_ascii_case(EVERYONE) || is_group(groups, local);
        let short = local.filter(|local| !self.more && !taken(local));
        let names = short.into_iter().chain([address]);
        let whole = |name: &&str| matches!(&mention::mentions(&format!("@{name}"))[..], [(range, _)] if range.len() == name.len() + 1);
        names.filter(whole).find(|name| self.named(name) == [address]).map(str::to_owned)
    }

    /// The first `most` people and `groups` whose name fits what is `written`, without the reader `me`, and how many fit.
    /// Names that start with it come first. The groups come after the people, and everyone comes last, so that Enter never
    /// tells many by surprise.
    fn offers(&self, groups: &[Group], written: &str, me: &str, most: usize) -> (Vec<Offer>, usize) {
        let written = written.to_lowercase();
        let rank = |address: &str| {
            let address = address.to_lowercase();
            let local = address.split('@').next().unwrap_or_default();
            if address.starts_with(&written) { Some(0) } else { (local.split(['.', '_', '-']).any(|part| part.starts_with(&written))).then_some(1) }
        };
        let others = self.addresses.iter().filter(|address| !address.eq_ignore_ascii_case(me));
        let mut fitting: Vec<_> = others.filter_map(|address| Some((rank(address)?, address))).collect();
        fitting.sort();
        let everyone = EVERYONE.starts_with(&written) && self.addresses.len() > 1;
        let part = |group: &&Group| group.name.split(['_', '-']).any(|part| part.starts_with(&written)) || group.name.starts_with(&written);
        let groups_fit: Vec<_> = groups.iter().filter(part).collect();
        let found = fitting.len() + groups_fit.len() + usize::from(everyone);
        let people = most - usize::from(everyone) - groups_fit.len().min(GROUP_PLACES);
        let mut offers: Vec<_> = fitting
            .into_iter()
            .filter_map(|(_, address)| Some(Offer { label: address.clone(), name: self.name_of(address, groups)? }))
            .take(people)
            .collect();
        let left = most - usize::from(everyone) - offers.len();
        offers.extend(groups_fit.into_iter().take(left).map(|group| {
            let here = if group.here == 1 { "1 person here".to_owned() } else { format!("{} people here", group.here) };
            Offer { label: format!("{} ({here})", group.name), name: group.name.clone() }
        }));
        if everyone {
            let room = if self.more { "everyone in the room".to_owned() } else { format!("everyone ({} people)", self.addresses.len()) };
            offers.push(Offer { label: room, name: EVERYONE.to_owned() });
        }
        (offers, found)
    }
}

impl Picker {
    pub(crate) fn listed(&mut self, room: String, members: Members) {
        self.people.insert(room, People { addresses: members.people.into_iter().map(|(address, _)| address).collect(), more: members.more });
    }

    pub(crate) fn grouped(&mut self, room: String, groups: Vec<Group>) {
        self.mine = groups.iter().filter(|group| group.mine).map(|group| group.name.clone()).collect();
        self.groups.insert(room, groups);
    }

    pub(crate) fn forget(&mut self, room: &str) {
        self.people.remove(room);
        self.groups.remove(room);
        self.writing.take_if(|writing| writing.room == room);
    }

    /// The room the people offered over `field` take.
    pub(crate) fn height(&self, field: Field) -> f32 {
        self.writing.as_ref().filter(|writing| writing.field == field).map_or(0.0, |writing| writing.height)
    }
}

/// The byte the text cursor of the box `id` is at in `text`.
fn caret(ctx: &Context, id: Id, text: &str) -> Option<usize> {
    let at = TextEditState::load(ctx, id)?.cursor.char_range()?.primary.index;
    Some(text.char_indices().nth(at.into()).map_or(text.len(), |(byte, _)| byte))
}

fn is_group(groups: &[Group], name: &str) -> bool {
    groups.iter().any(|group| group.name.eq_ignore_ascii_case(name))
}

/// The words that name `me` or one of `my_groups`, except in code, where nobody is told of them either.
pub(crate) fn named(words: &crate::text::Formatted, me: &str, my_groups: &BTreeSet<String>) -> Vec<std::ops::Range<usize>> {
    let local = me.split('@').next().unwrap_or_default();
    let mine = |name: &str| name == EVERYONE || name.eq_ignore_ascii_case(me) || name.eq_ignore_ascii_case(local) || my_groups.contains(name);
    mention::mentions(&words.text).into_iter().filter(|(range, name)| mine(name) && !words.is_code(range.start)).map(|(range, _)| range).collect()
}

impl Window {
    pub(crate) fn mention_text(&mut self, field: Field) -> &mut String {
        match field {
            Field::Composer => &mut self.draft,
            Field::Thread => &mut self.thread_draft,
        }
    }

    /// Over the box `id`, while a mention is written in it: the people it may name. Call before the box is drawn, as it
    /// takes the keys that are for them.
    pub(crate) fn mention_ui(&mut self, ui: &mut Ui, room: &str, field: Field, id: Id, phone: bool) {
        let ctx = ui.ctx().clone();
        let before = self.mentions.writing.take_if(|writing| writing.field == field);
        let before = before.filter(|writing| writing.room == room);
        let focused = ctx.memory(|memory| memory.focused());
        let here = focused.is_some_and(|focused| focused == id || before.as_ref().is_some_and(|writing| writing.buttons.contains(&focused)));
        if !self.mentions.offered || !here {
            return;
        }
        let text = self.mention_text(field).clone();
        let writing = caret(&ctx, id, &text).and_then(|caret| mention::typing(&text, caret));
        let Some((range, written)) = writing else {
            self.mentions.away.take_if(|(of, ..)| *of == field);
            return;
        };
        if self.mentions.away.as_ref().is_some_and(|(of, away, start)| (*of, away.as_str(), *start) == (field, room, range.start)) {
            return;
        }
        if before.is_none_or(|writing| writing.start != range.start) {
            self.actions.push(Action::Room(Command::ListMentionable { room: room.to_owned() }));
        }
        let mut now = Writing { field, room: room.to_owned(), start: range.start, buttons: Vec::new(), drawn: ctx.cumulative_pass_nr(), height: 0.0 };
        let Some(people) = self.mentions.people.get(room) else {
            self.mentions.writing = Some(now);
            return;
        };
        let groups = self.mentions.groups.get(room).map_or(&[][..], Vec::as_slice);
        let (offers, found) = people.offers(groups, written, &self.email, if phone { 4 } else { 6 });
        let enter_takes = people.named(written).is_empty() && !is_group(groups, written);
        if offers.is_empty() {
            self.mentions.writing = Some(now);
            return;
        }
        let in_box = focused == Some(id);
        let plain = |key: Key| ui.input_mut(|input| input.modifiers.is_none() && input.consume_key(Modifiers::NONE, key));
        let mut chosen = (in_box && enter_takes && plain(Key::Enter)).then_some(0);
        let go = in_box && (plain(Key::ArrowUp) || plain(Key::ArrowDown));
        let shown = ui.scope(|ui| {
            let keys = match (phone, enter_takes) {
                (true, _) => "",
                (false, true) => " Enter takes the first; Up or Down goes to them.",
                (false, false) => " Up or Down goes to them.",
            };
            let shown = if found > offers.len() { format!(", {} shown", offers.len()) } else { String::new() };
            let matches = if found == 1 { "match" } else { "matches" };
            live_label(ui, "crewcraft-mention", RichText::new(format!("{found} {matches}{shown}.{keys}")).weak());
            ui.horizontal_wrapped(|ui| {
                for (index, offer) in offers.iter().enumerate() {
                    let button = ui.button(&offer.label);
                    if go && index == 0 {
                        button.request_focus();
                    }
                    if button.clicked() {
                        chosen = Some(index);
                    }
                    now.buttons.push(button.id);
                }
            });
        });
        now.height = shown.response.rect.height();
        let Some(offer) = chosen.and_then(|index| offers.get(index)) else {
            self.mentions.writing = Some(now);
            return;
        };
        let spaced = text[range.end..].starts_with(char::is_whitespace);
        let put = format!("@{}{}", offer.name, if spaced { "" } else { " " });
        let after = range.start + put.len() + usize::from(spaced);
        let text = self.mention_text(field);
        text.replace_range(range, &put);
        let after = text.get(..after).unwrap_or(text).chars().count();
        if let Some(mut state) = TextEditState::load(&ctx, id) {
            state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(after))));
            state.store(&ctx, id);
        }
        self.focus_mention_box(field);
    }

    fn focus_mention_box(&mut self, field: Field) {
        self.focus_to = Some(match field {
            Field::Composer => Return::Composer,
            Field::Thread => Return::ThreadReply,
        });
    }

    /// Put the people offered away, with focus back in the box. False when none were on the screen.
    pub(crate) fn close_mentions(&mut self, ctx: &Context) -> bool {
        let shown = |writing: &mut Writing| !writing.buttons.is_empty() && writing.drawn + 1 >= ctx.cumulative_pass_nr();
        let Some(writing) = self.mentions.writing.take_if(shown) else { return false };
        self.focus_mention_box(writing.field);
        self.mentions.away = Some((writing.field, writing.room, writing.start));
        true
    }
}
