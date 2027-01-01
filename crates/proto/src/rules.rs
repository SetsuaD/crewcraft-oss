//! What an organization lets its people do here (docs/SERVER.md, task T656), announced by `more::RULES`.
//!
//! Owns: `Doing` (what can be kept for some), `Who`, `Barred` (what one person may not do), `RuleAct`, `RulesNow`, and their
//! codec. Used by: `request` and `administration` (the two ways to ask), the server, which keeps to the rules whatever an app
//! does, and the app, which leaves out what its person may not do.
//!
//! There is one rule for each `Doing`, so two rules never say different things of one person, and the rule alone is the reason.
//!
//! - request `MayDo` (`request::MAY_DO`, tag 137): nothing. Answered `Ok { cursor }`: what the person may not do, the bit
//!   `1 << (code - 1)` for each.
//! - a refused request answers `Error` with code 38, with or without the feature
//! - act 14 of `administration`: `u8 what`, then 1 read: `str person (empty: nobody)`, 2 set: `u8 doing | who`
//! - its answer: `u8 n | n x (u8 doing | who) | u16 g | g x str group | u16 t | t x str group`: the rules that do not let
//!   everybody, all groups there are, and the groups of the person who was asked about
//! - `who`: `u8 1 everybody, 2 only, 3 everybody except`, and for 2 and 3 `u8 n | n x str group`

use crate::administration::{read_named, write_count};
use crate::mention::{self, MAX_NAME};
use crate::message::CodecError;
use crate::people_groups;
use crate::request::{MAX_AUTHOR, read_array, read_string, write_str};

/// The most groups one rule names.
pub const MAX_GROUPS: usize = 20;

/// Something that a rule can keep for some people.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Doing {
    /// Change a message of their own after it was sent.
    EditMessages,
    /// Delete a message of their own. Who leads a room or moderates still deletes what others wrote there.
    DeleteMessages,
    /// Make rooms, teams and channels. Direct messages are always there.
    CreateRooms,
    /// Mark a message as urgent.
    UrgentMessages,
    /// Send files, voice messages among them.
    SendFiles,
    /// Start calls and schedule meetings. Everybody joins those of their rooms.
    StartCalls,
    /// Schedule meetings that guests join with a link, by somebody who can schedule meetings at all.
    InviteGuests,
}

impl Doing {
    pub const ALL: [Self; 7] =
        [Self::EditMessages, Self::DeleteMessages, Self::CreateRooms, Self::UrgentMessages, Self::SendFiles, Self::StartCalls, Self::InviteGuests];

    /// Its byte on the wire and in the journal, which never changes.
    pub fn code(self) -> u8 {
        match self {
            Self::EditMessages => 1,
            Self::DeleteMessages => 2,
            Self::CreateRooms => 3,
            Self::UrgentMessages => 4,
            Self::SendFiles => 5,
            Self::StartCalls => 6,
            Self::InviteGuests => 7,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|doing| doing.code() == code)
    }

    /// What commands and the audit log call it.
    pub fn word(self) -> &'static str {
        match self {
            Self::EditMessages => "edit-messages",
            Self::DeleteMessages => "delete-messages",
            Self::CreateRooms => "create-rooms",
            Self::UrgentMessages => "urgent-messages",
            Self::SendFiles => "send-files",
            Self::StartCalls => "start-calls",
            Self::InviteGuests => "invite-guests",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|doing| doing.word() == word)
    }

    fn bit(self) -> u64 {
        1 << (self.code() - 1)
    }
}

/// What somebody may not do. Bits that this build does not know are left alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Barred(pub u64);

impl Barred {
    pub fn has(self, doing: Doing) -> bool {
        self.0 & doing.bit() != 0
    }

    #[must_use]
    pub fn with(self, doing: Doing) -> Self {
        Self(self.0 | doing.bit())
    }
}

/// For whom something is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Who {
    #[default]
    Everybody,
    /// Only the people of these groups; nobody when there is none.
    Only(Vec<String>),
    /// Everybody but the people of these groups.
    Except(Vec<String>),
}

impl Who {
    /// The same with each group once and in order, or `None` when no such rule can be: a name that no group has, or too many.
    pub fn in_order(self) -> Option<Self> {
        let sorted = |mut groups: Vec<String>| {
            groups.sort();
            groups.dedup();
            (groups.len() <= MAX_GROUPS && groups.iter().all(|name| mention::is_group_name(name))).then_some(groups)
        };
        Some(match self {
            Self::Everybody => Self::Everybody,
            Self::Only(groups) => Self::Only(sorted(groups)?),
            Self::Except(groups) => Some(sorted(groups)?).filter(|groups| !groups.is_empty()).map_or(Self::Everybody, Self::Except),
        })
    }

    pub fn groups(&self) -> &[String] {
        match self {
            Self::Everybody => &[],
            Self::Only(groups) | Self::Except(groups) => groups,
        }
    }

    /// Whether it is for somebody who is in the groups that `is_in` says.
    pub fn includes(&self, is_in: impl Fn(&str) -> bool) -> bool {
        match self {
            Self::Everybody => true,
            Self::Only(groups) => groups.iter().any(|group| is_in(group)),
            Self::Except(groups) => !groups.iter().any(|group| is_in(group)),
        }
    }

    /// What commands and the audit log call it: "everybody", "nobody", "only a,b" or "except a,b".
    pub fn words(&self) -> String {
        match self {
            Self::Everybody => "everybody".to_owned(),
            Self::Only(groups) if groups.is_empty() => "nobody".to_owned(),
            Self::Only(groups) => format!("only {}", groups.join(",")),
            Self::Except(groups) => format!("except {}", groups.join(",")),
        }
    }

    /// What `words` says, also with spaces between the groups and in capitals.
    pub fn from_words(words: &str) -> Option<Self> {
        let (how, groups) = words.trim().split_once(char::is_whitespace).unwrap_or((words.trim(), ""));
        let groups: Vec<String> = groups.split(',').map(|name| name.trim().to_lowercase()).filter(|name| !name.is_empty()).collect();
        match (how, groups.is_empty()) {
            ("everybody", true) => Some(Self::Everybody),
            ("nobody", true) => Some(Self::Only(Vec::new())),
            ("only", false) => Self::Only(groups).in_order(),
            ("except", false) => Self::Except(groups).in_order(),
            _ => None,
        }
    }
}

/// What an administrator does with the rules. The answer is how they are then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleAct {
    /// How they are, and with a `person` which groups that one is in.
    Read {
        person: Option<String>,
    },
    Set {
        doing: Doing,
        who: Who,
    },
}

/// The rules of a server.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RulesNow {
    /// Those that do not let everybody.
    pub rules: Vec<(Doing, Who)>,
    /// The groups there are.
    pub groups: Vec<String>,
    /// The groups of the person who was asked about.
    pub theirs: Vec<String>,
}

impl RulesNow {
    pub fn who(&self, doing: Doing) -> Who {
        self.rules.iter().find(|(of, _)| *of == doing).map(|(_, who)| who.clone()).unwrap_or_default()
    }
}

/// Write `who` as the wire and the journal have it.
pub fn write_who(out: &mut Vec<u8>, who: &Who) -> Result<(), CodecError> {
    out.push(match who {
        Who::Everybody => 1,
        Who::Only(_) => 2,
        Who::Except(_) => 3,
    });
    if *who != Who::Everybody {
        let groups = who.groups();
        let count = Some(groups.len()).filter(|count| *count <= MAX_GROUPS).and_then(|count| u8::try_from(count).ok());
        out.push(count.ok_or(CodecError::FieldLength)?);
        for group in groups {
            write_str(out, group, 1, MAX_NAME)?;
        }
    }
    Ok(())
}

pub fn read_who(bytes: &[u8], pos: &mut usize) -> Result<Who, CodecError> {
    let [how] = read_array::<1>(bytes, pos)?;
    if how == 1 {
        return Ok(Who::Everybody);
    }
    if !matches!(how, 2 | 3) {
        return Err(CodecError::BadKind(how));
    }
    let [count] = read_array::<1>(bytes, pos)?;
    if usize::from(count) > MAX_GROUPS {
        return Err(CodecError::FieldLength);
    }
    let groups = (0..count).map(|_| read_string(bytes, pos, 1, MAX_NAME)).collect::<Result<Vec<_>, _>>()?;
    let who = if how == 2 { Who::Only(groups) } else { Who::Except(groups) };
    // One way to write each, and no name that no group can have.
    who.clone().in_order().filter(|ordered| *ordered == who).ok_or(CodecError::BadKind(how))
}

pub(crate) fn write_rule_act(out: &mut Vec<u8>, act: &RuleAct) -> Result<(), CodecError> {
    match act {
        RuleAct::Read { person } => {
            out.push(1);
            write_str(out, person.as_deref().unwrap_or_default(), 0, MAX_AUTHOR)
        }
        RuleAct::Set { doing, who } => {
            out.extend_from_slice(&[2, doing.code()]);
            write_who(out, who)
        }
    }
}

pub(crate) fn read_rule_act(bytes: &[u8], pos: &mut usize) -> Result<RuleAct, CodecError> {
    match read_array::<1>(bytes, pos)? {
        [1] => Ok(RuleAct::Read { person: Some(read_string(bytes, pos, 0, MAX_AUTHOR)?).filter(|person| !person.is_empty()) }),
        [2] => {
            let [code] = read_array::<1>(bytes, pos)?;
            let doing = Doing::from_code(code).ok_or(CodecError::BadKind(code))?;
            Ok(RuleAct::Set { doing, who: read_who(bytes, pos)? })
        }
        [other] => Err(CodecError::BadKind(other)),
    }
}

pub(crate) fn write_rules_now(out: &mut Vec<u8>, now: &RulesNow) -> Result<(), CodecError> {
    out.push(u8::try_from(now.rules.len()).map_err(|_| CodecError::FieldLength)?);
    for (doing, who) in &now.rules {
        out.push(doing.code());
        write_who(out, who)?;
    }
    for groups in [&now.groups, &now.theirs] {
        write_count(out, groups.len(), people_groups::MAX_GROUPS)?;
        for group in groups {
            write_str(out, group, 1, MAX_NAME)?;
        }
    }
    Ok(())
}

pub(crate) fn read_rules_now(bytes: &[u8], pos: &mut usize) -> Result<RulesNow, CodecError> {
    let [count] = read_array::<1>(bytes, pos)?;
    let mut now = RulesNow::default();
    for _ in 0..count {
        let [code] = read_array::<1>(bytes, pos)?;
        let who = read_who(bytes, pos)?;
        // A rule from after this build is not shown, and does not keep the others from being seen.
        now.rules.extend(Doing::from_code(code).map(|doing| (doing, who)));
    }
    now.groups = read_named(bytes, pos, people_groups::MAX_GROUPS, |pos| read_string(bytes, pos, 1, MAX_NAME))?;
    now.theirs = read_named(bytes, pos, people_groups::MAX_GROUPS, |pos| read_string(bytes, pos, 1, MAX_NAME))?;
    Ok(now)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn named(groups: &[&str]) -> Vec<String> {
        groups.iter().map(|group| (*group).to_owned()).collect()
    }

    #[test]
    fn what_a_rule_is_called_reads_back_as_the_same_rule() {
        for who in [Who::Everybody, Who::Only(Vec::new()), Who::Only(named(&["leads"])), Who::Except(named(&["interns", "temps"]))] {
            assert_eq!(Who::from_words(&who.words()), Some(who));
        }
        assert_eq!(Who::from_words("only Temps, interns,temps"), Some(Who::Only(named(&["interns", "temps"]))));
        // Nothing that could be meant for everybody, or for nobody, is taken from half a rule.
        for bad in ["", "only", "except", "everybody interns", "nobody interns", "interns", "only inte rns", "except @interns"] {
            assert_eq!(Who::from_words(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_group_decides_for_its_people_only() {
        let leads = |group: &str| group == "leads";
        let none = |_: &str| false;
        assert!(Who::Only(named(&["leads", "temps"])).includes(leads) && !Who::Only(named(&["temps"])).includes(leads));
        assert!(!Who::Except(named(&["leads", "temps"])).includes(leads) && Who::Except(named(&["leads"])).includes(none));
        assert!(!Who::Only(Vec::new()).includes(leads));
    }

    #[test]
    fn a_rule_that_nobody_writes_is_not_read() {
        let mut out = Vec::new();
        write_who(&mut out, &Who::Except(named(&["interns", "temps"]))).unwrap();
        assert_eq!(read_who(&out, &mut 0), Ok(Who::Except(named(&["interns", "temps"]))));
        // Nobody left out is everybody, which has its own way to be written; and the groups are in order.
        for bad in [vec![3, 0], vec![9], [&out[..2], &out[11..], &out[2..11]].concat()] {
            assert!(read_who(&bad, &mut 0).is_err(), "{bad:?}");
        }
        for end in 0..out.len() {
            assert!(read_who(&out[..end], &mut 0).is_err(), "{end}");
        }
    }

    #[test]
    fn a_rule_of_a_later_server_leaves_the_others_to_be_seen() {
        let now = RulesNow { rules: vec![(Doing::SendFiles, Who::Only(Vec::new()))], groups: named(&["temps"]), theirs: Vec::new() };
        let mut out = Vec::new();
        write_rules_now(&mut out, &now).unwrap();
        out[0] = 2;
        out.splice(1..1, [200, 1]);
        assert_eq!(read_rules_now(&out, &mut 0), Ok(now));
    }
}
