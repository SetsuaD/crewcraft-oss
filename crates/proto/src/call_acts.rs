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
//! `person` presents no more. Fields an act does not use are empty
//! and 0. Answered `Ok { cursor }` with the call's id and one frame: `u8 tag (172) | u32 id | u8 leads (0 or 1) | u64
//! muted_ms | str muted_by | str spotlight | u8 n | n × str person | u8 m | m × (str person | u8 reaction | u64 number)`. With
//! `more::CALL_ROLES` the tag is 192, and the roles follow: `u8 only | u8 n | n × str presenter`.

use crate::call_roles::{CallRoles, EVERYTHING, read_roles, write_roles};
use crate::message::CodecError;
use crate::push::reaction_name;
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, read_u64, write_str};

/// The first byte of the frame that answers.
pub const CALL_NOW_TAG: u8 = 172;
/// The first byte of the same with the roles.
pub const CALL_ROLES_TAG: u8 = 192;
/// The most raised hands one frame names, the longest up first.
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
}

impl CallAct {
    /// Whether a server that does not know roles does not know this either.
    pub fn is_about_roles(&self) -> bool {
        matches!(self, Self::OnlyPresenters(_) | Self::Present(_) | Self::StopPresenting(_))
    }

    /// Whom it is about.
    fn person(&self) -> &str {
        match self {
            Self::LowerHandOf(person) | Self::Spotlight(person) | Self::Present(person) | Self::StopPresenting(person) => person,
            _ => "",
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
}

impl CallNow {
    /// What `person`, whom this is for, may do in the call, as bits of `call_roles`.
    pub fn allows(&self, person: &str) -> u8 {
        self.roles.as_ref().filter(|_| !self.leads).map_or(EVERYTHING, |roles| roles.allows(person))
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
    };
    let named = matches!(act, CallAct::LowerHandOf(_) | CallAct::Spotlight(_) | CallAct::Present(_) | CallAct::StopPresenting(_));
    if matches!(act, CallAct::React(_)) && reaction_name(reaction).is_none() {
        return Err(CodecError::BadKind(reaction));
    }
    if matches!(act, CallAct::OnlyPresenters(_)) && reaction & !EVERYTHING != 0 {
        return Err(CodecError::BadKind(code));
    }
    out.push(code);
    write_str(out, act.person(), usize::from(named), MAX_AUTHOR)?;
    out.push(reaction);
    Ok(())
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
        _ => return Err(CodecError::BadKind(code)),
    };
    Ok(act)
}

pub fn encode_call_now(id: u32, now: &CallNow) -> Result<Vec<u8>, CodecError> {
    let count = |len: usize, most: usize| u8::try_from(len).ok().filter(|_| len <= most).ok_or(CodecError::FieldLength);
    let mut out = vec![if now.roles.is_some() { CALL_ROLES_TAG } else { CALL_NOW_TAG }];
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
    if let Some(roles) = &now.roles {
        write_roles(&mut out, roles)?;
    }
    Ok(out)
}

pub fn decode_call_now(bytes: &[u8]) -> Result<(u32, CallNow), CodecError> {
    let mut pos = 0;
    let at = &mut pos;
    let [tag] = read_array::<1>(bytes, at)?;
    if !matches!(tag, CALL_NOW_TAG | CALL_ROLES_TAG) {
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
    let roles = (tag == CALL_ROLES_TAG).then(|| read_roles(bytes, at)).transpose()?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, CallNow { leads, muted_ms, muted_by, spotlight, hands, reactions, roles }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{CallAct, CallNow, CallReaction, MAX_CALL_REACTIONS, MAX_HANDS, decode_call_now, encode_call_now};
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
        ];
        for (code, act) in acts.into_iter().enumerate() {
            let named = !act.person().is_empty();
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
        };
        let roles = Some(CallRoles { only: SPEAK, presenters: vec![BO.into()] });
        for now in [now.clone(), CallNow::default(), CallNow { roles, ..now.clone() }] {
            let bytes = encode_call_now(7, &now).unwrap();
            assert_eq!(decode_call_now(&bytes), Ok((7, now)));
            (0..bytes.len()).for_each(|end| assert!(decode_call_now(&bytes[..end]).is_err(), "{end}"));
            assert_eq!(decode_call_now(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        }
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
