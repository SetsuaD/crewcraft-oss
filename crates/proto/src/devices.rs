//! A person's own devices (task T469): which ones can connect, which are signed in, and signing one out or removing it.
//!
//! Owns: the two requests' fields and the devices frame. Announced by `more::DEVICES`. Used by the server's connection and
//! device session, and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `ListDevices` (`request::LIST_DEVICES`, tag 75): no fields. Answered `Ok { cursor: n }` and then one devices
//!   frame: `u8 tag (157) | u32 id | u8 n | n × (u64 number | str name | u8 flags | u64 added_ms | u64 seen_ms)`, by number.
//!   Flag 1 is the device that asks and flag 2 one that is signed in; no other flag is accepted. Only devices that can
//!   still connect are listed, not removed ones or ones whose certificate ran out.
//! - request `EndDevice` (`request::END_DEVICE`, tag 76): `u8 what | u64 number`. 1 signs that device out, 2 signs out
//!   every device but the asking one (the number is 0), 3 removes that device for good. Answered `Ok { cursor }` with how
//!   many devices that changed, 0 when they were signed out already. The asking device cannot end itself: it signs out.
//! - request `DeviceCode` (`request::DEVICE_CODE`, tag 130; task T630, announced by `more::DEVICE_CODES`): `u8 n (0 or 6) |
//!   n digits` of the person's authenticator. Answered `Ok { cursor: 0 }` and then the frame an administrator's invitation
//!   has (`administration`, tag 197, kind 4). An error 35 says that the server needs a code and none came, 36 that it did not
//!   accept the one that came. A person who signs in only through their organization has no such code and sends none.

use crate::message::CodecError;
use crate::request::{read_array, read_string, read_u32, read_u64, write_str};

/// The first byte of a devices frame.
pub const DEVICES_TAG: u8 = 157;
/// The most devices one frame lists: more than a person can have.
pub const MAX_LISTED_DEVICES: usize = 64;
/// The longest name of a device, in bytes.
pub const MAX_DEVICE_NAME: usize = 256;

/// How many digits an authenticator shows.
pub const CODE_DIGITS: usize = 6;

const THIS: u8 = 1;
const SIGNED_IN: u8 = 2;

/// One of the person's devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnDevice {
    /// Its number on the server, which an operator sees too.
    pub number: u64,
    /// The name it was enrolled under.
    pub name: String,
    /// Whether it is the device that asked.
    pub this: bool,
    /// Whether it can be used without signing in again.
    pub signed_in: bool,
    pub added_ms: u64,
    /// The last use of it the server knows of. A server forgets later ones when it restarts, so it may be used since.
    pub seen_ms: u64,
}

/// The digits a person's authenticator shows. They count once and for a minute, and are still never part of a log.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AuthenticatorCode([u8; CODE_DIGITS]);

impl AuthenticatorCode {
    /// Exactly `CODE_DIGITS` digits, or `None`.
    pub fn new(digits: &str) -> Option<Self> {
        Self::from_bytes(digits.as_bytes().try_into().ok()?)
    }

    fn from_bytes(digits: [u8; CODE_DIGITS]) -> Option<Self> {
        digits.iter().all(u8::is_ascii_digit).then_some(Self(digits))
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or_default()
    }
}

impl std::fmt::Debug for AuthenticatorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthenticatorCode(..)")
    }
}

pub(crate) fn write_code(out: &mut Vec<u8>, code: Option<&AuthenticatorCode>) {
    out.push(if code.is_some() { CODE_DIGITS as u8 } else { 0 });
    out.extend(code.iter().flat_map(|code| code.0));
}

pub(crate) fn read_code(bytes: &[u8], pos: &mut usize) -> Result<Option<AuthenticatorCode>, CodecError> {
    match read_array::<1>(bytes, pos)? {
        [0] => Ok(None),
        [6] => AuthenticatorCode::from_bytes(read_array(bytes, pos)?).map(Some).ok_or(CodecError::FieldLength),
        _ => Err(CodecError::FieldLength),
    }
}

/// What to do with the person's devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndDevice {
    /// Sign one out: it must sign in again before it can be used.
    SignOut(u64),
    /// Sign out all but the one that asks.
    SignOutOthers,
    /// Never let one in again. The person needs a new invitation to use it.
    Remove(u64),
}

impl EndDevice {
    /// `FieldLength` for device 0.
    pub(crate) fn write(self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        let (what, number) = match self {
            Self::SignOut(number @ 1..) => (1, number),
            Self::SignOutOthers => (2, 0),
            Self::Remove(number @ 1..) => (3, number),
            Self::SignOut(0) | Self::Remove(0) => return Err(CodecError::FieldLength),
        };
        out.push(what);
        out.extend_from_slice(&u64::to_be_bytes(number));
        Ok(())
    }

    pub(crate) fn read(bytes: &[u8], pos: &mut usize) -> Result<Self, CodecError> {
        let [what] = read_array::<1>(bytes, pos)?;
        match (what, read_u64(bytes, pos)?) {
            (1, number @ 1..) => Ok(Self::SignOut(number)),
            (2, 0) => Ok(Self::SignOutOthers),
            (3, number @ 1..) => Ok(Self::Remove(number)),
            (1..=3, _) => Err(CodecError::FieldLength),
            _ => Err(CodecError::BadKind(what)),
        }
    }
}

/// The devices frame answering `ListDevices` request `id`. `FieldLength` for more than `MAX_LISTED_DEVICES` or a name
/// outside 1 to `MAX_DEVICE_NAME` bytes.
pub fn encode_devices(id: u32, devices: &[OwnDevice]) -> Result<Vec<u8>, CodecError> {
    if devices.len() > MAX_LISTED_DEVICES {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![DEVICES_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(devices.len() as u8);
    for device in devices {
        out.extend_from_slice(&device.number.to_be_bytes());
        write_str(&mut out, &device.name, 1, MAX_DEVICE_NAME)?;
        out.push(if device.this { THIS } else { 0 } | if device.signed_in { SIGNED_IN } else { 0 });
        out.extend_from_slice(&device.added_ms.to_be_bytes());
        out.extend_from_slice(&device.seen_ms.to_be_bytes());
    }
    Ok(out)
}

/// Read exactly one devices frame: its request id and the devices.
pub fn decode_devices(bytes: &[u8]) -> Result<(u32, Vec<OwnDevice>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != DEVICES_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let [count] = read_array::<1>(bytes, &mut pos)?;
    if usize::from(count) > MAX_LISTED_DEVICES {
        return Err(CodecError::FieldLength);
    }
    let mut devices = Vec::with_capacity(count.into());
    for _ in 0..count {
        let number = read_u64(bytes, &mut pos)?;
        let name = read_string(bytes, &mut pos, 1, MAX_DEVICE_NAME)?;
        let [flags] = read_array::<1>(bytes, &mut pos)?;
        if flags & !(THIS | SIGNED_IN) != 0 {
            return Err(CodecError::BadKind(flags));
        }
        let (added_ms, seen_ms) = (read_u64(bytes, &mut pos)?, read_u64(bytes, &mut pos)?);
        devices.push(OwnDevice { number, name, this: flags & THIS != 0, signed_in: flags & SIGNED_IN != 0, added_ms, seen_ms });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, devices))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn devices_and_requests_read_back_and_what_is_not_valid_is_refused() {
        let device = |number, name: &str, this, signed_in| OwnDevice { number, name: name.into(), this, signed_in, added_ms: 5, seen_ms: 9 };
        let devices = vec![device(3, "Laptop", true, true), device(8, "Phone", false, false)];
        let bytes = encode_devices(7, &devices).unwrap();
        assert_eq!(decode_devices(&bytes).unwrap(), (7, devices.clone()));
        for end in 0..bytes.len() {
            assert!(decode_devices(&bytes[..end]).is_err(), "cut at {end}");
        }
        assert_eq!(decode_devices(&[bytes, vec![0]].concat()), Err(CodecError::TrailingBytes));
        assert_eq!(encode_devices(7, &vec![devices[0].clone(); MAX_LISTED_DEVICES + 1]), Err(CodecError::FieldLength));

        for request in [EndDevice::SignOut(4), EndDevice::SignOutOthers, EndDevice::Remove(4)].map(|end| Request::EndDevice { end }) {
            assert_eq!(decode_request(&encode_request(2, &request).unwrap()).unwrap(), (2, request));
        }
        assert_eq!(decode_request(&encode_request(2, &Request::ListDevices).unwrap()).unwrap(), (2, Request::ListDevices));
        assert_eq!(encode_request(2, &Request::EndDevice { end: EndDevice::Remove(0) }), Err(CodecError::FieldLength));
        // Signing out "the others" names none: a number there is a mistake, not one more thing to do.
        let mut others = encode_request(2, &Request::EndDevice { end: EndDevice::SignOutOthers }).unwrap();
        *others.last_mut().unwrap() = 1;
        assert_eq!(decode_request(&others), Err(CodecError::FieldLength));
    }
}
