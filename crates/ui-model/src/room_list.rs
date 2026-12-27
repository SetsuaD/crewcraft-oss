//! The room list in the list pane (REQUIREMENTS 2.20): which rooms the user follows, which one is open, and the unread
//! badges. Task T300. The person's own settings (T346, REQUIREMENTS 2.2) order and filter it: pinned rooms come first,
//! hidden rooms leave the list (a room search still finds them), and muted or hidden rooms add nothing to the total.

use std::collections::BTreeMap;

use crewcraft_client_core::room_view::RoomSettings;

use crate::{Command, RoomRow};

/// The rooms the user follows, at most one of them selected.
#[derive(Debug, Default)]
pub struct RoomList {
    /// (name, unread), in the order added. `rows` sorts; the list is small enough that sorting per call is cheap.
    rooms: Vec<(String, u32)>,
    selected: Option<String>,
    /// The person's own settings, by room; a room missing here has none set (T346).
    settings: BTreeMap<String, RoomSettings>,
    /// What to show for a room instead of its name, for a direct message (T318).
    labels: BTreeMap<String, String>,
    /// The name people gave each room, by room, as the server lists it (T319c).
    names: BTreeMap<String, String>,
    /// What to show for a room that is not a direct message: its name, told apart from every other room's (T319c).
    shown: BTreeMap<String, String>,
}

impl RoomList {
    /// No rooms, none selected.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a room by name with 0 unread. Returns false, and changes nothing, when the name is empty or only whitespace,
    /// or when a room with exactly this name is already listed. Names are compared exactly (case matters).
    pub fn add(&mut self, name: &str) -> bool {
        if name.trim().is_empty() || self.position(name).is_some() {
            return false;
        }
        self.rooms.push((name.to_owned(), 0));
        self.tell_apart();
        true
    }

    /// Take a room out of the list, with its unread count, settings and selection (T319a): the person is no longer in
    /// it. Returns whether it was listed.
    pub fn remove(&mut self, name: &str) -> bool {
        let Some(index) = self.position(name) else {
            return false;
        };
        self.rooms.remove(index);
        self.settings.remove(name);
        self.names.remove(name);
        self.clear_selection(name);
        self.tell_apart();
        true
    }

    /// Every room the person has not hidden: pinned rooms first, then the rest, each part sorted by label (the name of
    /// a room without one) ignoring ASCII case, then by the exact label and name to break ties.
    pub fn rows(&self) -> Vec<RoomRow> {
        let mut rows = self.rows_where(|settings| !settings.hidden);
        rows.sort_by_key(|row| !self.settings(&row.name).pinned);
        rows
    }

    /// The rooms the person hid, sorted as `rows` sorts (T346). They are still memberships: a room search shows
    /// them, and a new message in one does not bring it back into `rows`.
    pub fn hidden_rows(&self) -> Vec<RoomRow> {
        self.rows_where(|settings| settings.hidden)
    }

    /// Record the person's own settings for a listed room (T346). Returns whether the room is listed (an unknown name
    /// changes nothing).
    pub fn set_settings(&mut self, name: &str, settings: RoomSettings) -> bool {
        if self.position(name).is_none() {
            return false;
        }
        self.settings.insert(name.to_owned(), settings);
        true
    }

    /// The person's own settings for a room; none set for a room never given any.
    pub fn settings(&self, name: &str) -> RoomSettings {
        self.settings.get(name).copied().unwrap_or_default()
    }

    /// Show these labels for the rooms they name, and every other room by its name (T318). A label may come before its
    /// room does.
    pub fn set_labels(&mut self, labels: BTreeMap<String, String>) {
        self.labels = labels;
        self.tell_apart();
    }

    /// Show the name people gave each of these rooms, by room, instead of the short name the app knows it by (T319c).
    /// A direct message keeps its label. No two rooms read the same, so `named` finds one room: a name that another
    /// room has too, or that is another room's label or short name, is followed by the room's own short name.
    pub fn set_names(&mut self, names: BTreeMap<String, String>) {
        self.names = names;
        self.tell_apart();
    }

    fn tell_apart(&mut self) {
        let group = |room: &String| !self.labels.contains_key(room);
        let taken = |room: &String, name: &String| {
            self.labels.values().any(|label| label == name)
                || self.rooms.iter().any(|(other, _)| other != room && other == name)
                || self.names.iter().any(|(other, theirs)| other != room && (other == name || (theirs == name && group(other))))
        };
        let told = |(room, name): (&String, &String)| {
            let text = if taken(room, name) { format!("{name} ({room})") } else { name.clone() };
            (room.clone(), text)
        };
        let mut shown: BTreeMap<String, String> = self.names.iter().filter(|(room, _)| group(room)).map(told).collect();
        // A name with a short name after it can still be what another room reads as: such rooms keep their short names.
        let reads = |text: &String| {
            let unnamed = |(room, _): &&(String, u32)| room == text && group(room) && !shown.contains_key(room);
            self.labels.values().filter(|label| *label == text).count()
                + shown.values().filter(|other| *other == text).count()
                + self.rooms.iter().filter(unnamed).count()
        };
        let twice: Vec<String> = shown.iter().filter(|(_, text)| reads(text) > 1).map(|(room, _)| room.clone()).collect();
        for room in twice {
            shown.remove(&room);
        }
        self.shown = shown;
    }

    /// What to show for the room `name`: its label, else the name people gave it, else its own name.
    pub fn label<'a>(&'a self, name: &'a str) -> &'a str {
        self.labels.get(name).or_else(|| self.shown.get(name)).map_or(name, String::as_str)
    }

    /// The name of the room shown as `text`; `text` itself when no room reads so.
    pub fn named<'a>(&'a self, text: &'a str) -> &'a str {
        let reads = |(_, label): &(&String, &String)| label.as_str() == text;
        self.labels.iter().find(reads).or_else(|| self.shown.iter().find(reads)).map_or(text, |(name, _)| name)
    }

    fn rows_where(&self, keep: impl Fn(RoomSettings) -> bool) -> Vec<RoomRow> {
        let mut rows: Vec<RoomRow> = self
            .rooms
            .iter()
            .filter(|(name, _)| keep(self.settings(name)))
            .map(|(name, unread)| RoomRow {
                name: name.clone(),
                label: self.label(name).to_owned(),
                unread: *unread,
                selected: self.is_selected(name),
            })
            .collect();
        rows.sort_by_cached_key(|row| (row.label.to_ascii_lowercase(), row.label.clone(), row.name.clone()));
        rows
    }

    /// Open a room. For a listed room that is not already selected: select it, set its unread count to 0, and return
    /// `Command::Sync` for it. For the room already selected, or a name not listed: change nothing and return `None`.
    pub fn select(&mut self, name: &str) -> Option<Command> {
        if self.is_selected(name) {
            return None;
        }
        let index = self.position(name)?;
        self.rooms[index].1 = 0;
        self.selected = Some(name.to_owned());
        Some(Command::Sync { room: name.to_owned() })
    }

    /// The selected room's name, if any.
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Record a room's unread count from the worker. Returns whether the room is listed (an unknown name changes
    /// nothing). The selected room's count stays 0, because the user is looking at it.
    pub fn set_unread(&mut self, name: &str, unread: u32) -> bool {
        let Some(index) = self.position(name) else {
            return false;
        };
        if !self.is_selected(name) {
            self.rooms[index].1 = unread;
        }
        true
    }

    /// Apply an authoritative personal count, including a rewind from another device while this room is selected.
    pub fn set_read_state(&mut self, name: &str, unread: u64) -> bool {
        let Some(index) = self.position(name) else { return false };
        self.rooms[index].1 = u32::try_from(unread).unwrap_or(u32::MAX);
        true
    }

    /// Leave the conversation without clearing its authoritative unread count (T344).
    pub fn clear_selection(&mut self, name: &str) {
        if self.is_selected(name) {
            self.selected = None;
        }
    }

    /// The sum of the unread counts of the rooms the person neither muted nor hid, for the app-bar badge (T346). Each
    /// row keeps its own count. Saturates at `u32::MAX`.
    pub fn total_unread(&self) -> u32 {
        self.rooms
            .iter()
            .filter(|(name, _)| {
                let settings = self.settings(name);
                !settings.muted && !settings.hidden
            })
            .fold(0u32, |sum, (_, unread)| sum.saturating_add(*unread))
    }

    /// Whether the room is listed, also when the person hid it.
    pub fn has(&self, name: &str) -> bool {
        self.position(name).is_some()
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.rooms.iter().position(|(listed, _)| listed == name)
    }

    fn is_selected(&self, name: &str) -> bool {
        self.selected.as_deref() == Some(name)
    }
}

#[cfg(test)]
mod room_settings_tests {
    use super::*;

    fn names(rows: &[RoomRow]) -> Vec<&str> {
        rows.iter().map(|row| row.name.as_str()).collect()
    }

    #[test]
    fn pinned_rooms_lead_hidden_rooms_leave_and_muted_or_hidden_unread_stays_out_of_the_total() {
        let mut list = RoomList::new();
        for name in ["alpha", "beta", "gamma", "delta"] {
            assert!(list.add(name));
            assert!(list.set_unread(name, 2));
        }
        let before = list.total_unread();
        assert!(list.set_settings("gamma", RoomSettings { pinned: true, ..RoomSettings::default() }));
        assert!(list.set_settings("beta", RoomSettings { hidden: true, ..RoomSettings::default() }));
        assert!(list.set_settings("delta", RoomSettings { muted: true, ..RoomSettings::default() }));
        assert!(!list.set_settings("unknown", RoomSettings { pinned: true, ..RoomSettings::default() }));
        let rows = list.rows();
        assert_eq!(names(&rows).first(), Some(&"gamma"));
        assert!(!names(&rows).contains(&"beta"));
        assert!(names(&rows).contains(&"delta"));
        assert_eq!(names(&list.hidden_rows()), vec!["beta"]);
        assert!(list.total_unread() < before);
        assert_eq!(rows.iter().find(|row| row.name == "delta").map(|row| row.unread), Some(2), "a muted row keeps its own count");
        // A new message in a hidden room changes its count but never brings it back into the list.
        assert!(list.set_unread("beta", 5));
        assert!(!names(&list.rows()).contains(&"beta"));
        let total = list.total_unread();
        assert!(list.set_unread("beta", 9));
        assert_eq!(list.total_unread(), total);
        // Unpinning and unhiding restore the plain order.
        list.set_settings("gamma", RoomSettings::default());
        list.set_settings("beta", RoomSettings::default());
        assert_eq!(names(&list.rows()), vec!["alpha", "beta", "delta", "gamma"]);
        assert!(list.select("beta").is_some(), "a once-hidden room can be opened again");
    }
}

#[cfg(test)]
mod room_names_tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(room, text)| ((*room).to_owned(), (*text).to_owned())).collect()
    }

    /// Every room reads differently, and what it reads as finds it.
    #[track_caller]
    fn told_apart(list: &RoomList, rooms: &[&str]) {
        let mut read: Vec<&str> = rooms.iter().map(|room| list.label(room)).collect();
        read.sort_unstable();
        read.dedup();
        assert_eq!(read.len(), rooms.len(), "{read:?}");
        for room in rooms {
            assert_eq!(list.named(list.label(room)), *room);
        }
    }

    #[test]
    fn no_two_rooms_read_the_same_whatever_people_called_them() {
        let rooms = ["general", "plans", "pair", "team", "notes"];
        let mut list = RoomList::new();
        for room in rooms {
            assert!(list.add(room));
        }
        list.set_labels(map(&[("pair", "bo@example.org")]));
        // One name twice, a direct message's own name, the address a direct message reads as, and nothing for `notes`.
        list.set_names(map(&[("general", "Team"), ("plans", "Team"), ("pair", "Our pair"), ("team", "bo@example.org")]));
        told_apart(&list, &rooms);
        assert_eq!(list.label("pair"), "bo@example.org", "a direct message reads as its person");
        assert!(list.label("general").starts_with("Team") && list.label("plans").starts_with("Team"));
        assert!(list.label("team").starts_with("bo@example.org "), "the name people gave it is still what it starts with");

        // A room named as the app knows another, and one named as that room then reads.
        list.set_names(map(&[("general", "notes"), ("plans", "notes (general)")]));
        told_apart(&list, &rooms);
        assert_eq!(list.label("notes"), "notes");

        list.set_names(map(&[("general", "notes")]));
        assert!(list.label("general").starts_with("notes "), "{}", list.label("general"));

        // Alone with its name, a room reads as just that, in whichever order the two lists came.
        list.set_names(map(&[("general", "Team")]));
        assert_eq!(list.label("general"), "Team");
        list.set_labels(map(&[("pair", "Team")]));
        told_apart(&list, &rooms);
        assert_eq!(list.label("pair"), "Team");
        assert!(list.remove("pair"));
        list.set_labels(BTreeMap::new());
        assert_eq!(list.label("general"), "Team");

        // A room that comes after the names is told apart from them, and one that goes frees what it read as.
        list.set_names(map(&[("general", "late")]));
        assert_eq!(list.label("general"), "late");
        assert!(list.add("late"));
        told_apart(&list, &["general", "late"]);
        assert!(list.remove("late"));
        assert_eq!(list.label("general"), "late");
        // A room that is gone is not what its name finds.
        assert!(list.remove("general"));
        assert_eq!(list.named("late"), "late");
    }
}
