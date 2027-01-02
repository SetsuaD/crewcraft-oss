//! What the organization lets its people do on this server (task T656, REQUIREMENTS 2.12 "Policies").
//!
//! Owns: `Rules`, rebuilt from the journal (`Op::Rule`), which request is which `Doing`, and whether somebody may. Called by
//! `connection`, before any request of a person is carried out, so it counts for every app and every way in, and by the server
//! program for its operator and its administrators, who set the rules. `crewcraft_proto::rules` says what a rule is, and
//! `people_groups` who is in which group.
//!
//! A rule counts from the moment it is set, for everybody who is connected too. It takes nothing back: a room that was made
//! stays, a call goes on, and a message that waits for its time is sent. Administrators are people like others here; they can
//! change the rule. Services have their own list of what they may do (`connection`), and none of these rules.

use std::collections::BTreeMap;

use crewcraft_proto::guest::GuestMeetingChange;
use crewcraft_proto::importance::Importance;
use crewcraft_proto::request::Request;
use crewcraft_proto::rules::{Barred, Doing, RulesNow, Who};
use crewcraft_proto::series::SeriesAct;
use crewcraft_proto::teams::TeamAsk;

use crate::durable::{DurableError, DurableServer};
use crate::op::Op;

/// For whom each thing is that is not for everybody.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Rules(BTreeMap<Doing, Who>);

impl Rules {
    pub(crate) fn set(&mut self, doing: Doing, who: Who) {
        if who == Who::Everybody {
            self.0.remove(&doing);
        } else {
            self.0.insert(doing, who);
        }
    }

    pub fn who(&self, doing: Doing) -> Who {
        self.0.get(&doing).cloned().unwrap_or_default()
    }
}

/// Why a rule was not set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleError {
    /// There is no such group of people. Somebody who mistyped the name of one to leave out would let all of it.
    NoSuchGroup(String),
    /// Too many groups, or a name that no group can have.
    Bad,
    Durable(DurableError),
}

impl From<DurableError> for RuleError {
    fn from(error: DurableError) -> Self {
        Self::Durable(error)
    }
}

/// What `request` is, of what a rule can keep somebody from: they need to be let do all of it.
fn doings(request: &Request) -> &'static [Doing] {
    let urgent = |importance: Option<Importance>| if importance == Some(Importance::Urgent) { &[Doing::UrgentMessages][..] } else { &[] };
    match request {
        Request::Edit { .. } => &[Doing::EditMessages],
        Request::Delete { .. } => &[Doing::DeleteMessages],
        Request::CreateRoom { .. }
        | Request::Continue { .. }
        | Request::Team(TeamAsk::Create { .. } | TeamAsk::CreateLike { .. } | TeamAsk::AddChannel { .. }) => &[Doing::CreateRooms],
        Request::Marked { importance, .. } => urgent(Some(*importance)),
        Request::Later { draft } | Request::Repeat { draft, .. } => urgent(draft.importance),
        Request::UploadBegin { .. } => &[Doing::SendFiles],
        // A meeting that is there can still be changed, and a call that runs be joined.
        Request::CallStart { .. } | Request::MeetingSave { meeting: 0, .. } | Request::MeetingSeries(SeriesAct::Make { .. }) => &[Doing::StartCalls],
        Request::GuestMeetingSave { change: GuestMeetingChange::Create(_) } => &[Doing::StartCalls, Doing::InviteGuests],
        _ => &[],
    }
}

impl DurableServer {
    pub fn rules(&self) -> &Rules {
        &self.rules
    }

    pub fn may(&self, user: &str, doing: Doing) -> bool {
        self.rules.0.get(&doing).is_none_or(|who| who.includes(|group| self.server.groups().get(group).is_some_and(|people| people.contains(user))))
    }

    /// What `user` may not do.
    pub fn barred(&self, user: &str) -> Barred {
        self.rules.0.keys().filter(|doing| !self.may(user, **doing)).fold(Barred::default(), |barred, doing| barred.with(*doing))
    }

    /// Whether a rule keeps `user` from `request`.
    pub(crate) fn keeps_from(&self, user: &str, request: &Request) -> bool {
        if doings(request).iter().all(|doing| self.may(user, *doing)) {
            return false;
        }
        match request {
            // Who leads a room still deletes what others wrote there.
            Request::Delete { room, target } => {
                self.previews.get(room).and_then(|room| room.get(target)).is_some_and(|message| message.author == user)
            }
            _ => true,
        }
    }

    /// Whether `set_rule` would change anything, or why it would not do it.
    pub fn would_set_rule(&self, doing: Doing, who: &Who) -> Result<bool, RuleError> {
        self.check_alive()?;
        let who = who.clone().in_order().ok_or(RuleError::Bad)?;
        let before = self.rules.who(doing);
        // A group of the rule as it was can be gone by now, with the last of its people.
        let known = |name: &&String| self.server.groups().contains_key(*name) || before.groups().contains(name);
        if let Some(unknown) = who.groups().iter().find(|name| !known(name)) {
            return Err(RuleError::NoSuchGroup(unknown.clone()));
        }
        Ok(before != who)
    }

    /// Let only `who` do `doing` from now on. `Ok(false)` when it was so already.
    pub fn set_rule(&mut self, doing: Doing, who: Who) -> Result<bool, RuleError> {
        if !self.would_set_rule(doing, &who)? {
            return Ok(false);
        }
        let who = who.in_order().ok_or(RuleError::Bad)?;
        self.record(&Op::Rule { doing, who: who.clone() })?;
        self.rules.set(doing, who);
        Ok(true)
    }

    /// All rules, all groups, and the groups `person` is in.
    pub fn rules_now(&self, person: Option<&str>) -> RulesNow {
        RulesNow {
            rules: self.rules.0.iter().map(|(doing, who)| (*doing, who.clone())).collect(),
            groups: self.group_names(),
            theirs: person.map(|person| self.groups_of(person)).unwrap_or_default(),
        }
    }
}
