//! What people do in a call besides speaking (task T510): raise a hand, react, and, for those who lead it, mute everybody
//! else, take hands down and put one person in the spotlight.
//!
//! Owns: `CallAct` as a request carries it and the frame that answers with how the call is now. Announced by
//! `more::CALL_ACTS`. Used by the server's connection and the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8): request `CallAct` (`request::CALL_ACT`, tag 96):
//! `str room | u64 call | u8 act | str person | u8 reaction`. Acts: 0 nothing, only ask; 1 raise one's hand; 2 take it
//! down; 3 react with `reaction` (a code of `push::REACTIONS`); 4 take everybody's hand down; 5 take the hand of `person`
//! down; 6 mute everybody else; 7 put `person` in the spotlight; 8 end the spotlight. Only with `more::CALL_ROLES` (task
//! T565): 9 what only presenters may do from here on is `reaction`, as bits of `call_roles`; 10 `person` presents; 11
//! `person` presents no more. Only with `more::CALL_HOLD` (task T649): 12 put the call on hold; joining it again ends that. 13 ring
//! `person`, who is in the room and not in the call (task T650). Only with `more::CALL_GROUPS` (task T652): 14 split the call
//! into groups, which follow as in `call_groups`, and with none everybody is together again; 15 put `person` into group
//! `reaction`, or with 0 out of every group.
//! Fields an act does not use are empty and 0. Answered `Ok { cursor }` with the call's id and one frame: `u8 tag (172) | u32 id | u8 leads (0 or 1) | u64
//! muted_ms | str muted_by | str spotlight | u8 n | n × str person | u8 m | m × (str person | u8 reaction | u64 number)`. With
//! `more::CALL_ROLES` the tag is 192, and the roles follow: `u8 only | u8 n | n × str presenter`. With `more::CALL_HOLD`, while
//! somebody has the call on hold or is being rung, the tag is 203, and after the roles both follow: `u8 n | n × str person` who
//! holds it, then the same of who is rung. With `more::CALL_GROUPS`, while the call is split, the tag is 204, and after all of
//! these, each of which may be nobody, the groups follow as in `call_groups`.

use crate::call_groups::{CallGroups, is_group, read_groups, write_groups};
use crate::call_roles::{CallRoles, EVERYTHING, read_roles, write_roles};
use crate::message::CodecError;
use crate::push::reaction_name;
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, read_u64, write_str};

/// The first byte of the frame that answers.
pub const CALL_NOW_TAG: u8 = 172;
/// The first byte of the same with the roles.
pub const CALL_ROLES_TAG: u8 = 192;
/// The first byte of the same with who has the call on hold and who is rung.
pub const CALL_HELD_TAG: u8 = 203;
/// The first byte of the same with the groups.
pub const CALL_GROUPS_TAG: u8 = 204;
/// The most raised hands one frame names, the longest up first, and the most people who have the call on hold, or are rung.
pub const MAX_HANDS: usize = 64;
/// The most reactions one frame carries, the newest.
pub const MAX_CALL_REACTIONS: usize = 32;

/// Something a person does in the call they are in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallAct {
    /// Nothing: only ask how the call is.
    Look,
    RaiseHand,
    LowerHand,
    /// A code of `push::REACTIONS`.
    React(u8),
    LowerHands,
    LowerHandOf(String),
    MuteOthers,
    Spotlight(String),
    EndSpotlight,
    /// What only presenters may do, as bits of `call_roles`; 0 for everybody may do all.
    OnlyPresenters(u8),
    Present(String),
    StopPresenting(String),
    /// Be in the call without hearing it or being heard.
    Hold,
    /// Ring somebody of the room who is not in the call.
    Ring(String),
    /// Split the call into these groups, for so many minutes, or 0 until somebody ends it. With nobody in one, everybody is
    /// together again.
    Split {
        minutes: u16,
        places: Vec<(String, u8)>,
    },
    /// Put somebody into another group, or with 0 out of every one.
    Place {
        person: String,
        group: u8,
    },
}

impl CallAct {
    /// Whether a server that does not know roles does not know this either.
    pub fn is_about_roles(&self) -> bool {
        matches!(self, Self::OnlyPresenters(_) | Self::Present(_) | Self::StopPresenting(_))
    }

    /// Whether a server that does not know groups does not know this either.
    pub fn is_about_groups(&self) -> bool {
        matches!(self, Self::Split { .. } | Self::Place { .. })
    }

    /// Whom it is about.
    fn person(&self) -> Option<&str> {
        match self {
            Self::LowerHandOf(person)
            | Self::Spotlight(person)
            | Self::Present(person)
            | Self::StopPresenting(person)
            | Self::Ring(person)
            | Self::Place { person, .. } => Some(person),
            _ => None,
        }
    }
}

/// Somebody's reaction. A new one has a greater `number` than every one before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallReaction {
    pub person: String,
    pub reaction: u8,
    pub number: u64,
}

/// How a call is now, for one person in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallNow {
    /// Whether they may mute the others, take hands down and choose the spotlight.
    pub leads: bool,
    /// When everybody but `muted_by` was last muted; 0 for never. Later is greater.
    pub muted_ms: u64,
    pub muted_by: String,
    /// Who is in the spotlight.
    pub spotlight: Option<String>,
    /// Whose hand is up, the longest up first.
    pub hands: Vec<String>,
    /// The reactions of the last few seconds, at most one of a person.
    pub reactions: Vec<CallReaction>,
    /// Who may do what; `None` from a server that does not know roles.
    pub roles: Option<CallRoles>,
    /// Who has the call on hold.
    pub held: Vec<String>,
    /// Who is being rung into it.
    pub rung: Vec<String>,
    /// The groups, while the call is split.
    pub groups: Option<CallGroups>,
}

impl CallNow {
    /// What `person`, whom this is for, may do in the call, as bits of `call_roles`. In a group everybody may do everything.
    pub fn allows(&self, person: &str) -> u8 {
        let limited = !self.leads && self.group(person) == 0;
        self.roles.as_ref().filter(|_| limited).map_or(EVERYTHING, |roles| roles.allows(person))
    }

    /// The group `person` is in, 0 for none.
    pub fn group(&self, person: &str) -> u8 {
        self.groups.as_ref().map_or(0, |groups| groups.of(person))
    }
}

pub(crate) fn write_act(out: &mut Vec<u8>, act: &CallAct) -> Result<(), CodecError> {
    let (code, reaction) = match act {
        CallAct::Look => (0, 0),
        CallAct::RaiseHand => (1, 0),
        CallAct::LowerHand => (2, 0),
        CallAct::React(reaction) => (3, *reaction),
        CallAct::LowerHands => (4, 0),
        CallAct::LowerHandOf(_) => (5, 0),
        CallAct::MuteOthers => (6, 0),
        CallAct::Spotlight(_) => (7, 0),
        CallAct::EndSpotlight => (8, 0),
        CallAct::OnlyPresenters(what) => (9, *what),
        CallAct::Present(_) => (10, 0),
        CallAct::StopPresenting(_) => (11, 0),
        CallAct::Hold => (12, 0),
        CallAct::Ring(_) => (13, 0),
        CallAct::Split { .. } => (14, 0),
        CallAct::Place { group, .. } => (15, *group),
    };
    if matches!(act, CallAct::React(_)) && reaction_name(reaction).is_none() {
        return Err(CodecError::BadKind(reaction));
    }
    if matches!(act, CallAct::OnlyPresenters(_)) && reaction & !EVERYTHING != 0 {
        return Err(CodecError::BadKind(code));
    }
    if matches!(act, CallAct::Place { .. }) && reaction != 0 && !is_group(reaction) {
        return Err(CodecError::BadKind(code));
    }
    out.push(code);
    write_str(out, act.person().unwrap_or_default(), usize::from(act.person().is_some()), MAX_AUTHOR)?;
    out.push(reaction);
    match act {
        CallAct::Split { minutes, places } => write_groups(out, *minutes, places),
        _ => Ok(()),
    }
}

pub(crate) fn read_act(bytes: &[u8], pos: &mut usize) -> Result<CallAct, CodecError> {
    let [code] = read_array::<1>(bytes, pos)?;
    let person = read_string(bytes, pos, 0, MAX_AUTHOR)?;
    let [reaction] = read_array::<1>(bytes, pos)?;
    let act = match (code, person.is_empty(), reaction) {
        (0, true, 0) => CallAct::Look,
        (1, true, 0) => CallAct::RaiseHand,
        (2, true, 0) => CallAct::LowerHand,
        (3, true, reaction) if reaction_name(reaction).is_some() => CallAct::React(reaction),
        (4, true, 0) => CallAct::LowerHands,
        (5, false, 0) => CallAct::LowerHandOf(person),
        (6, true, 0) => CallAct::MuteOthers,
        (7, false, 0) => CallAct::Spotlight(person),
        (8, true, 0) => CallAct::EndSpotlight,
        (9, true, what) if what & !EVERYTHING == 0 => CallAct::OnlyPresenters(what),
        (10, false, 0) => CallAct::Present(person),
        (11, false, 0) => CallAct::StopPresenting(person),
        (12, true, 0) => CallAct::Hold,
        (13, false, 0) => CallAct::Ring(person),
        (14, true, 0) => {
            let (minutes, places) = read_groups(bytes, pos)?;
            CallAct::Split { minutes, places }
        }
        (15, false, group) if group == 0 || is_group(group) => CallAct::Place { person, group },
        _ => return Err(CodecError::BadKind(code)),
    };
    Ok(act)
}

pub fn encode_call_now(id: u32, now: &CallNow) -> Result<Vec<u8>, CodecError> {
    let count = |len: usize, most: usize| u8::try_from(len).ok().filter(|_| len <= most).ok_or(CodecError::FieldLength);
    let tag = match (&now.roles, now.held.is_empty() && now.rung.is_empty()) {
        _ if now.groups.is_some() => CALL_GROUPS_TAG,
        (_, false) => CALL_HELD_TAG,
        (Some(_), true) => CALL_ROLES_TAG,
        (None, true) => CALL_NOW_TAG,
    };
    let mut out = vec![tag];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(now.leads));
    out.extend_from_slice(&now.muted_ms.to_be_bytes());
    write_str(&mut out, &now.muted_by, 0, MAX_AUTHOR)?;
    write_str(&mut out, now.spotlight.as_deref().unwrap_or_default(), 0, MAX_AUTHOR)?;
    out.push(count(now.hands.len(), MAX_HANDS)?);
    for person in &now.hands {
        write_str(&mut out, person, 1, MAX_AUTHOR)?;
    }
    out.push(count(now.reactions.len(), MAX_CALL_REACTIONS)?);
    for reaction in &now.reactions {
        write_str(&mut out, &reaction.person, 1, MAX_AUTHOR)?;
        reaction_name(reaction.reaction).ok_or(CodecError::BadKind(reaction.reaction))?;
        out.push(reaction.reaction);
        out.extend_from_slice(&reaction.number.to_be_bytes());
    }
    match &now.roles {
        Some(roles) => write_roles(&mut out, roles)?,
        None if tag == CALL_NOW_TAG => {}
        None => return Err(CodecError::BadKind(tag)),
    }
    if matches!(tag, CALL_HELD_TAG | CALL_GROUPS_TAG) {
        for people in [&now.held, &now.rung] {
            out.push(count(people.len(), MAX_HANDS)?);
            for person in people {
                write_str(&mut out, person, 1, MAX_AUTHOR)?;
            }
        }
    }
    if let Some(groups) = &now.groups {
        if groups.places.is_empty() {
            return Err(CodecError::FieldLength);
        }
        write_groups(&mut out, groups.minutes, &groups.places)?;
    }
    Ok(out)
}

fn read_people(bytes: &[u8], at: &mut usize) -> Result<Vec<String>, CodecError> {
    let [people] = read_array::<1>(bytes, at)?;
    if usize::from(people) > MAX_HANDS {
        return Err(CodecError::FieldLength);
    }
    (0..people).map(|_| read_string(bytes, at, 1, MAX_AUTHOR)).collect()
}

pub fn decode_call_now(bytes: &[u8]) -> Result<(u32, CallNow), CodecError> {
    let mut pos = 0;
    let at = &mut pos;
    let [tag] = read_array::<1>(bytes, at)?;
    if !matches!(tag, CALL_NOW_TAG | CALL_ROLES_TAG | CALL_HELD_TAG | CALL_GROUPS_TAG) {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, at)?;
    let leads = match read_array::<1>(bytes, at)? {
        [0] => false,
        [1] => true,
        [other] => return Err(CodecError::BadKind(other)),
    };
    let muted_ms = read_u64(bytes, at)?;
    let muted_by = read_string(bytes, at, 0, MAX_AUTHOR)?;
    let spotlight = Some(read_string(bytes, at, 0, MAX_AUTHOR)?).filter(|person| !person.is_empty());
    let count = |[count]: [u8; 1], most: usize| Some(usize::from(count)).filter(|count| *count <= most).ok_or(CodecError::FieldLength);
    let hands = count(read_array::<1>(bytes, at)?, MAX_HANDS)?;
    let hands = (0..hands).map(|_| read_string(bytes, at, 1, MAX_AUTHOR)).collect::<Result<_, _>>()?;
    let reactions = count(read_array::<1>(bytes, at)?, MAX_CALL_REACTIONS)?;
    let mut read = || {
        let person = read_string(bytes, at, 1, MAX_AUTHOR)?;
        let [reaction] = read_array::<1>(bytes, at)?;
        reaction_name(reaction).ok_or(CodecError::BadKind(reaction))?;
        Ok(CallReaction { person, reaction, number: read_u64(bytes, at)? })
    };
    let reactions = (0..reactions).map(|_| read()).collect::<Result<_, CodecError>>()?;
    let roles = (tag != CALL_NOW_TAG).then(|| read_roles(bytes, at)).transpose()?;
    let (held, rung) =
        if matches!(tag, CALL_HELD_TAG | CALL_GROUPS_TAG) { (read_people(bytes, at)?, read_people(bytes, at)?) } else { Default::default() };
    if held.is_empty() && rung.is_empty() && tag == CALL_HELD_TAG {
        return Err(CodecError::FieldLength);
    }
    let groups = (tag == CALL_GROUPS_TAG).then(|| read_groups(bytes, at)).transpose()?.map(|(minutes, places)| CallGroups { minutes, places });
    if groups.as_ref().is_some_and(|groups| groups.places.is_empty()) {
        return Err(CodecError::FieldLength);
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, CallNow { leads, muted_ms, muted_by, spotlight, hands, reactions, roles, held, rung, groups }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{CALL_GROUPS_TAG, CALL_HELD_TAG, CallAct, CallNow, CallReaction, MAX_CALL_REACTIONS, MAX_HANDS, decode_call_now, encode_call_now};
    use crate::call_groups::CallGroups;
    use crate::call_roles::{CallRoles, EVERYTHING, MAX_PRESENTERS, SHARE, SPEAK};
    use crate::message::CodecError;
    use crate::request::{Request, decode_request, encode_request};

    const BO: &str = "bo@example.org";

    #[test]
    fn every_act_comes_back_and_one_with_too_much_or_too_little_does_not() {
        let acts = [
            CallAct::Look,
            CallAct::RaiseHand,
            CallAct::LowerHand,
            CallAct::React(2),
            CallAct::LowerHands,
            CallAct::LowerHandOf(BO.into()),
            CallAct::MuteOthers,
            CallAct::Spotlight(BO.into()),
            CallAct::EndSpotlight,
            CallAct::OnlyPresenters(SPEAK | SHARE),
            CallAct::Present(BO.into()),
            CallAct::StopPresenting(BO.into()),
            CallAct::Hold,
            CallAct::Ring(BO.into()),
            CallAct::Place { person: BO.into(), group: 2 },
        ];
        for (code, act) in (0..14).chain([15]).zip(acts) {
            let named = act.person().is_some();
            let request = Request::CallAct { room: "r".into(), call: 9, act };
            let bytes = encode_request(7, &request).unwrap();
            assert_eq!(decode_request(&bytes).unwrap(), (7, request));
            (0..bytes.len()).for_each(|end| assert!(decode_request(&bytes[..end]).is_err(), "{end}"));

            // The other way round: a person where none belongs, or none where one does; and a reaction with every act.
            let start = bytes.len() - 3 - if named { BO.len() } else { 0 };
            let mut other = bytes[..start].to_vec();
            other.extend_from_slice(if named { &[0, 0, 0] } else { &[0, 1, b'x', 0] });
            assert_eq!(decode_request(&other), Err(CodecError::BadKind(code as u8)));
            let mut other = bytes.clone();
            *other.last_mut().unwrap() = 99;
            assert_eq!(decode_request(&other), Err(CodecError::BadKind(code as u8)));
        }
        for places in [Vec::new(), vec![(BO.to_owned(), 1), ("ana@example.org".to_owned(), 2)]] {
            let request = Request::CallAct { room: "r".into(), call: 9, act: CallAct::Split { minutes: 10, places } };
            let bytes = encode_request(7, &request).unwrap();
            (0..bytes.len()).for_each(|end| assert!(decode_request(&bytes[..end]).is_err(), "{end}"));
            assert_eq!(decode_request(&bytes), Ok((7, request)));
        }
        let place = CallAct::Place { person: BO.into(), group: crate::call_groups::MAX_GROUPS + 1 };
        assert!(encode_request(7, &Request::CallAct { room: "r".into(), call: 9, act: place }).is_err());
        let react = |reaction| encode_request(7, &Request::CallAct { room: "r".into(), call: 9, act: CallAct::React(reaction) });
        assert_eq!((react(0), react(99)), (Err(CodecError::BadKind(0)), Err(CodecError::BadKind(99))));
        assert!(encode_request(7, &Request::CallAct { room: "r".into(), call: 9, act: CallAct::Spotlight(String::new()) }).is_err());
        assert!(encode_request(7, &Request::CallAct { room: "r".into(), call: 9, act: CallAct::OnlyPresenters(EVERYTHING + 1) }).is_err());
    }

    #[test]
    fn how_a_call_is_comes_back_and_a_damaged_frame_does_not() {
        let reaction = |number| CallReaction { person: BO.into(), reaction: 1, number };
        let now = CallNow {
            leads: true,
            muted_ms: 5,
            muted_by: "ana@example.org".into(),
            spotlight: Some(BO.into()),
            hands: vec![BO.into(), "cy@example.org".into()],
            reactions: vec![reaction(3)],
            roles: None,
            held: Vec::new(),
            rung: Vec::new(),
            groups: None,
        };
        let roles = Some(CallRoles { only: SPEAK, presenters: vec![BO.into()] });
        let held = vec![BO.into(), "cy@example.org".into()];
        let with_rung = CallNow { roles: roles.clone(), rung: held.clone(), ..now.clone() };
        let with_held = CallNow { roles: roles.clone(), held, ..now.clone() };
        let split = CallNow { roles: roles.clone(), groups: Some(CallGroups { minutes: 5, places: vec![(BO.into(), 2)] }), ..now.clone() };
        // In a group they may speak though only presenters may.
        let limited = CallNow { leads: false, roles: Some(CallRoles { only: SPEAK, presenters: Vec::new() }), ..split.clone() };
        assert_eq!([BO, "ana@example.org"].map(|who| limited.allows(who)), [EVERYTHING, EVERYTHING & !SPEAK]);
        for now in [now.clone(), CallNow::default(), CallNow { roles, ..now.clone() }, with_held.clone(), with_rung.clone(), split.clone()] {
            let bytes = encode_call_now(7, &now).unwrap();
            assert_eq!(decode_call_now(&bytes), Ok((7, now)));
            (0..bytes.len()).for_each(|end| assert!(decode_call_now(&bytes[..end]).is_err(), "{end}"));
            assert_eq!(decode_call_now(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        }
        let empty = CallNow { groups: Some(CallGroups::default()), ..split.clone() };
        assert_eq!(encode_call_now(7, &empty), Err(CodecError::FieldLength));
        let mut empty = encode_call_now(7, &CallNow { groups: None, ..split }).unwrap();
        empty[0] = CALL_GROUPS_TAG;
        empty.extend([0; 6]);
        assert_eq!(decode_call_now(&empty), Err(CodecError::FieldLength));
        // Nobody on hold has one form only, and only a server that knows roles tells it.
        assert!(encode_call_now(7, &CallNow { roles: None, ..with_held.clone() }).is_err());
        let mut nobody = encode_call_now(7, &CallNow { held: Vec::new(), ..with_held.clone() }).unwrap();
        nobody[0] = CALL_HELD_TAG;
        nobody.extend([0, 0]);
        let mut too_many = nobody[..nobody.len() - 1].to_vec();
        too_many.push(MAX_HANDS as u8 + 1);
        too_many.extend([0, 1, b'x'].repeat(MAX_HANDS + 1));
        assert_eq!(decode_call_now(&too_many), Err(CodecError::FieldLength));
        assert_eq!(decode_call_now(&nobody), Err(CodecError::FieldLength));
        assert!(encode_call_now(7, &CallNow { held: vec!["x".into(); MAX_HANDS + 1], ..with_held }).is_err());
        assert!(encode_call_now(7, &CallNow { rung: vec!["x".into(); MAX_HANDS + 1], ..with_rung }).is_err());
        let many = CallNow { hands: vec!["x".into(); MAX_HANDS + 1], ..now.clone() };
        assert_eq!(encode_call_now(7, &many), Err(CodecError::FieldLength));
        // The most there may be, and one more put into the frame by hand.
        let hand = b"\0\x01x";
        let most = CallNow { hands: vec!["x".into(); MAX_HANDS], ..CallNow::default() };
        let mut frame = encode_call_now(7, &most).unwrap();
        assert_eq!(decode_call_now(&frame), Ok((7, most)));
        let end = frame.len() - 1;
        frame[end - MAX_HANDS * hand.len() - 1] += 1;
        frame.splice(end..end, *hand);
        assert_eq!(decode_call_now(&frame), Err(CodecError::FieldLength));
        let many = CallNow { reactions: vec![reaction(1); MAX_CALL_REACTIONS + 1], ..now.clone() };
        assert_eq!(encode_call_now(7, &many), Err(CodecError::FieldLength));
        for roles in
            [CallRoles { only: EVERYTHING + 1, ..Default::default() }, CallRoles { only: 0, presenters: vec![BO.into(); MAX_PRESENTERS + 1] }]
        {
            assert!(encode_call_now(7, &CallNow { roles: Some(roles), ..CallNow::default() }).is_err());
        }
        let mut bits = encode_call_now(7, &CallNow { roles: Some(CallRoles::default()), ..CallNow::default() }).unwrap();
        let at = bits.len() - 2;
        bits[at] = EVERYTHING + 1;
        assert_eq!(decode_call_now(&bits), Err(CodecError::BadKind(EVERYTHING + 1)));
        let mut unknown = encode_call_now(7, &now).unwrap();
        let at = unknown.len() - 9;
        unknown[at] = 99;
        assert_eq!(decode_call_now(&unknown), Err(CodecError::BadKind(99)));
    }
}
