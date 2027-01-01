//! Small groups in a call (task T652): whoever leads the call splits it, and each person hears and sees only their group until
//! everybody comes back together. Announced by `more::CALL_GROUPS`; asked for with `call_acts`, which also tells how it is, and
//! enforced by the media server, which is told with `media_control`.
//!
//! Owns: `CallGroups` and its bytes. Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! `u16 minutes | u16 n | n × (str person | u8 group)`, groups from 1 to `MAX_GROUPS`. Who is not named is with everybody who
//! is in no group.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_string, write_str};

/// The most groups a call is split into.
pub const MAX_GROUPS: u8 = 50;
/// The most people in groups: everybody a call can have.
pub const MAX_PLACED: usize = crate::media_control::MAX_ALLOWED;
/// The longest time after which everybody comes back by itself: eight hours.
pub const MAX_MINUTES: u16 = 480;

/// The groups of a call that is split.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallGroups {
    /// In how many minutes everybody is together again, rounded up; 0 when somebody has to say so.
    pub minutes: u16,
    /// Who is in which group. Somebody in the call who is not here waits outside the groups.
    pub places: Vec<(String, u8)>,
}

impl CallGroups {
    /// The group of `person`, 0 for none.
    pub fn of(&self, person: &str) -> u8 {
        self.places.iter().find(|(who, _)| who == person).map_or(0, |(_, group)| *group)
    }

    /// The largest number of a group somebody is in.
    pub fn last(&self) -> u8 {
        self.places.iter().map(|(_, group)| *group).max().unwrap_or(0)
    }
}

pub(crate) fn is_group(group: u8) -> bool {
    (1..=MAX_GROUPS).contains(&group)
}

pub(crate) fn write_groups(out: &mut Vec<u8>, minutes: u16, places: &[(String, u8)]) -> Result<(), CodecError> {
    let count = u16::try_from(places.len()).ok().filter(|_| places.len() <= MAX_PLACED && minutes <= MAX_MINUTES).ok_or(CodecError::FieldLength)?;
    out.extend_from_slice(&minutes.to_be_bytes());
    out.extend_from_slice(&count.to_be_bytes());
    places.iter().try_for_each(|(person, group)| {
        write_str(out, person, 1, MAX_AUTHOR)?;
        out.push(Some(*group).filter(|group| is_group(*group)).ok_or(CodecError::BadKind(*group))?);
        Ok(())
    })
}

pub(crate) fn read_groups(bytes: &[u8], pos: &mut usize) -> Result<(u16, Vec<(String, u8)>), CodecError> {
    let minutes = u16::from_be_bytes(read_array(bytes, pos)?);
    let count = usize::from(u16::from_be_bytes(read_array(bytes, pos)?));
    if count > MAX_PLACED || minutes > MAX_MINUTES {
        return Err(CodecError::FieldLength);
    }
    let mut one = || {
        let person = read_string(bytes, pos, 1, MAX_AUTHOR)?;
        let [group] = read_array::<1>(bytes, pos)?;
        if is_group(group) { Ok((person, group)) } else { Err(CodecError::BadKind(group)) }
    };
    Ok((minutes, (0..count).map(|_| one()).collect::<Result<_, _>>()?))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{MAX_GROUPS, MAX_MINUTES, MAX_PLACED, read_groups, write_groups};
    use crate::message::CodecError;

    fn written(minutes: u16, places: &[(String, u8)]) -> Result<Vec<u8>, CodecError> {
        let mut out = Vec::new();
        write_groups(&mut out, minutes, places).map(|()| out)
    }

    #[test]
    fn groups_come_back_and_what_is_too_much_is_neither_written_nor_read() {
        let place = |group| ("bo@example.org".to_owned(), group);
        let most = vec![place(MAX_GROUPS); MAX_PLACED];
        let bytes = written(MAX_MINUTES, &most).unwrap();
        assert_eq!(read_groups(&bytes, &mut 0), Ok((MAX_MINUTES, most.clone())));
        assert!(read_groups(&bytes[..bytes.len() - 1], &mut 0).is_err());

        assert!(written(MAX_MINUTES + 1, &[place(1)]).is_err());
        assert!(written(0, &[most, vec![place(1)]].concat()).is_err());
        assert!(written(0, &[(String::new(), 1)]).is_err());
        for group in [0, MAX_GROUPS + 1] {
            assert_eq!(written(0, &[place(group)]), Err(CodecError::BadKind(group)));
            let mut bytes = written(0, &[place(1)]).unwrap();
            *bytes.last_mut().unwrap() = group;
            assert_eq!(read_groups(&bytes, &mut 0), Err(CodecError::BadKind(group)));
        }
        let mut long = written(0, &[place(1)]).unwrap();
        long[..2].copy_from_slice(&(MAX_MINUTES + 1).to_be_bytes());
        assert_eq!(read_groups(&long, &mut 0), Err(CodecError::FieldLength));
        let mut many = written(0, &vec![place(1); MAX_PLACED]).unwrap();
        many[2..4].copy_from_slice(&(MAX_PLACED as u16 + 1).to_be_bytes());
        many.extend(written(0, &[place(1)]).unwrap().split_off(4));
        assert_eq!(read_groups(&many, &mut 0), Err(CodecError::FieldLength));
    }
}
