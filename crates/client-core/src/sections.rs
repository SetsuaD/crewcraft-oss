//! Changing a person's own sections of their room list (task T447).
//!
//! Owns: `Edit`, one change, and what it makes of the sections there are. The window tries an edit on its own copy to say
//! at once why it cannot be made; the worker makes it on what the server has, and again on what the server has by then
//! when another device was faster. So two devices changing different things both get what they asked for.

pub use crewcraft_proto::sections::{MAX_SECTION_NAME, MAX_SECTIONS, Section};
use crewcraft_proto::sections::{same_name, valid_name};

/// One change to the sections. Sections are named, not numbered, as another device may have moved them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// Make a section, last, with `room` in it if there is one.
    Make {
        name: String,
        room: Option<String>,
    },
    Rename {
        name: String,
        to: String,
    },
    /// Take a section away. Its rooms are in none then.
    Remove {
        name: String,
    },
    /// Move a section one place up or down; at the end already, it stays.
    Move {
        name: String,
        up: bool,
    },
    /// Put a room last in a section, or in none. The one it is in already keeps it where it is.
    Put {
        room: String,
        section: Option<String>,
    },
    /// Move a room one place up or down in its section.
    MoveRoom {
        room: String,
        up: bool,
    },
    /// Put a room in a section, before or after another one there; last when that one has gone (T515).
    PutBeside {
        room: String,
        section: String,
        other: String,
        after: bool,
    },
    /// Move a section before or after another one (T515).
    MoveBeside {
        name: String,
        other: String,
        after: bool,
    },
}

/// Why an edit cannot be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Not 1 to `MAX_SECTION_NAME` bytes, or with a control character.
    Name,
    /// Another section has the name.
    Taken,
    /// There are `MAX_SECTIONS` already.
    Full,
    /// The section is not there any more, or the room is in none.
    Gone,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Name => write!(output, "Give the section a name of up to {MAX_SECTION_NAME} letters."),
            Self::Taken => output.write_str("There is a section with that name already."),
            Self::Full => write!(output, "You have {MAX_SECTIONS} sections, the most there can be."),
            Self::Gone => output.write_str("That section is not there any more."),
        }
    }
}

/// The section `room` is in.
pub fn section_of<'a>(sections: &'a [Section], room: &str) -> Option<&'a Section> {
    sections.iter().find(|section| section.rooms.iter().any(|listed| listed == room))
}

fn find(sections: &[Section], name: &str) -> Result<usize, Refused> {
    sections.iter().position(|section| section.name == name).ok_or(Refused::Gone)
}

/// `name` without the space around it, if a section can have it; `but` is the one it is for.
fn free_name(sections: &[Section], name: &str, but: Option<usize>) -> Result<String, Refused> {
    let name = name.trim();
    if !valid_name(name) {
        return Err(Refused::Name);
    }
    let taken = sections.iter().enumerate().any(|(at, section)| Some(at) != but && same_name(&section.name, name));
    if taken { Err(Refused::Taken) } else { Ok(name.to_owned()) }
}

fn step<T>(list: &mut [T], at: usize, up: bool) {
    let to = if up { at.checked_sub(1) } else { Some(at + 1).filter(|to| *to < list.len()) };
    if let Some(to) = to {
        list.swap(at, to);
    }
}

/// `sections` after `edit`.
pub fn edited(sections: &[Section], edit: &Edit) -> Result<Vec<Section>, Refused> {
    let mut sections = sections.to_vec();
    let take_out = |sections: &mut Vec<Section>, room: &str| {
        sections.iter_mut().for_each(|section| section.rooms.retain(|listed| listed != room));
    };
    match edit {
        Edit::Make { name, room } => {
            let name = free_name(&sections, name, None)?;
            if sections.len() >= MAX_SECTIONS {
                return Err(Refused::Full);
            }
            if let Some(room) = room {
                take_out(&mut sections, room);
            }
            sections.push(Section { name, rooms: room.iter().cloned().collect() });
        }
        Edit::Rename { name, to } => {
            let at = find(&sections, name)?;
            sections[at].name = free_name(&sections, to, Some(at))?;
        }
        Edit::Remove { name } => {
            let at = find(&sections, name)?;
            sections.remove(at);
        }
        Edit::Move { name, up } => {
            let at = find(&sections, name)?;
            step(&mut sections, at, *up);
        }
        Edit::Put { room, section: None } => take_out(&mut sections, room),
        Edit::Put { room, section: Some(name) } => {
            let at = find(&sections, name)?;
            if !sections[at].rooms.contains(room) {
                take_out(&mut sections, room);
                sections[at].rooms.push(room.clone());
            }
        }
        Edit::MoveRoom { room, up } => {
            let found = sections.iter_mut().find_map(|section| {
                let at = section.rooms.iter().position(|listed| listed == room)?;
                Some((section, at))
            });
            let (section, at) = found.ok_or(Refused::Gone)?;
            step(&mut section.rooms, at, *up);
        }
        Edit::PutBeside { room, section, other, after } => {
            let at = find(&sections, section)?;
            if room != other {
                take_out(&mut sections, room);
                let rooms = &mut sections[at].rooms;
                let place = rooms.iter().position(|listed| listed == other).map_or(rooms.len(), |place| place + usize::from(*after));
                rooms.insert(place, room.clone());
            }
        }
        Edit::MoveBeside { name, other, after } => {
            let at = find(&sections, name)?;
            if name != other {
                let section = sections.remove(at);
                let place = find(&sections, other)? + usize::from(*after);
                sections.insert(place, section);
            }
        }
    }
    Ok(sections)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sections(of: Short) -> Vec<Section> {
        of.iter().map(|(name, rooms)| Section { name: (*name).to_owned(), rooms: rooms.iter().map(|room| (*room).to_owned()).collect() }).collect()
    }

    fn put(room: &str, section: Option<&str>) -> Edit {
        Edit::Put { room: room.to_owned(), section: section.map(str::to_owned) }
    }

    /// Sections with their rooms, written short.
    type Short<'a> = &'a [(&'a str, &'a [&'a str])];

    #[test]
    fn each_edit_does_what_it_says_and_a_room_is_in_one_section_at_most() -> Result<(), Refused> {
        let of = |name: &str| name.to_owned();
        let steps: [(Edit, Short); 11] = [
            (Edit::Make { name: of(" Clients "), room: Some(of("plans")) }, &[("Clients", &["plans"])]),
            (Edit::Make { name: of("Later"), room: None }, &[("Clients", &["plans"]), ("Later", &[])]),
            (put("site", Some("Clients")), &[("Clients", &["plans", "site"]), ("Later", &[])]),
            (put("plans", Some("Clients")), &[("Clients", &["plans", "site"]), ("Later", &[])]),
            (Edit::MoveRoom { room: of("site"), up: true }, &[("Clients", &["site", "plans"]), ("Later", &[])]),
            (Edit::MoveRoom { room: of("site"), up: true }, &[("Clients", &["site", "plans"]), ("Later", &[])]),
            (Edit::Move { name: of("Clients"), up: false }, &[("Later", &[]), ("Clients", &["site", "plans"])]),
            (put("site", Some("Later")), &[("Later", &["site"]), ("Clients", &["plans"])]),
            (Edit::Rename { name: of("Later"), to: of("later") }, &[("later", &["site"]), ("Clients", &["plans"])]),
            (put("plans", None), &[("later", &["site"]), ("Clients", &[])]),
            (Edit::Remove { name: of("later") }, &[("Clients", &[])]),
        ];
        let mut now = Vec::new();
        for (edit, after) in steps {
            now = edited(&now, &edit)?;
            assert_eq!(now, sections(after), "{edit:?}");
        }
        Ok(())
    }

    #[test]
    fn a_room_and_a_section_go_beside_another() -> Result<(), Refused> {
        let of = |name: &str| name.to_owned();
        let room = |room: &str, section: &str, other: &str, after| Edit::PutBeside { room: of(room), section: of(section), other: of(other), after };
        let section = |name: &str, other: &str, after| Edit::MoveBeside { name: of(name), other: of(other), after };
        let steps: [(Edit, Short); 9] = [
            (room("c", "A", "a", false), &[("A", &["c", "a", "b"]), ("B", &["d"]), ("C", &[])]),
            (room("c", "A", "a", true), &[("A", &["a", "c", "b"]), ("B", &["d"]), ("C", &[])]),
            (room("a", "A", "b", true), &[("A", &["c", "b", "a"]), ("B", &["d"]), ("C", &[])]),
            (room("b", "A", "b", true), &[("A", &["c", "b", "a"]), ("B", &["d"]), ("C", &[])]),
            (room("d", "A", "gone", false), &[("A", &["c", "b", "a", "d"]), ("B", &[]), ("C", &[])]),
            (section("C", "A", false), &[("C", &[]), ("A", &["c", "b", "a", "d"]), ("B", &[])]),
            (section("C", "B", true), &[("A", &["c", "b", "a", "d"]), ("B", &[]), ("C", &[])]),
            (section("A", "B", true), &[("B", &[]), ("A", &["c", "b", "a", "d"]), ("C", &[])]),
            (section("A", "A", false), &[("B", &[]), ("A", &["c", "b", "a", "d"]), ("C", &[])]),
        ];
        let mut now = sections(&[("A", &["a", "b"]), ("B", &["c", "d"]), ("C", &[])]);
        for (edit, after) in steps {
            now = edited(&now, &edit)?;
            assert_eq!(now, sections(after), "{edit:?}");
        }
        for gone in [room("a", "gone", "b", true), section("gone", "A", true), section("A", "gone", true)] {
            assert_eq!(edited(&now, &gone), Err(Refused::Gone), "{gone:?}");
        }
        Ok(())
    }

    #[test]
    fn an_edit_that_cannot_be_made_says_why() {
        let now = sections(&[("Clients", &["plans"]), ("Later", &[])]);
        let make = |name: &str| Edit::Make { name: name.to_owned(), room: None };
        let rename = |name: &str, to: &str| Edit::Rename { name: name.to_owned(), to: to.to_owned() };
        for (edit, why) in [
            (make("  "), Refused::Name),
            (make(&"x".repeat(MAX_SECTION_NAME + 1)), Refused::Name),
            (make("clients"), Refused::Taken),
            (rename("Later", "CLIENTS"), Refused::Taken),
            (rename("Gone", "New"), Refused::Gone),
            (put("site", Some("Gone")), Refused::Gone),
            (Edit::MoveRoom { room: "site".to_owned(), up: true }, Refused::Gone),
        ] {
            assert_eq!(edited(&now, &edit), Err(why), "{edit:?}");
        }
        let full: Vec<_> = (0..MAX_SECTIONS).map(|at| Section { name: at.to_string(), rooms: Vec::new() }).collect();
        assert_eq!(edited(&full, &make("New")), Err(Refused::Full));
    }
}
