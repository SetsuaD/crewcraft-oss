//! Each user's enrolled devices, identified by the SHA-256 fingerprint of the device's client certificate. A revoked
//! fingerprint is banned for good: it can never be enrolled again, by anyone. Task T127.
//!
//! A user may have `MAX_DEVICES` devices that can still connect. A device whose newest certificate was issued more
//! than `CERTIFICATE_LIFE_MS` ago cannot: its certificate has run out, it can no longer renew it, and its key cannot
//! be enrolled again. It stays in the list, not revoked, but no longer counts toward the limit (task T242c).

use std::collections::HashMap;

/// Devices one user may have that are not revoked and whose certificate has not run out.
pub const MAX_DEVICES: usize = 10;
/// How long after its newest certificate was issued a device still counts toward `MAX_DEVICES`: the 90 days a device
/// certificate lasts. Replaying an account journal applies this rule again to every enrollment in it, so this number
/// may only ever get smaller: a larger one would count devices a past enrollment did not, and refuse that enrollment.
pub const CERTIFICATE_LIFE_MS: u64 = 90 * 24 * 60 * 60 * 1000;
/// Longest device name, in chars after trimming.
pub const MAX_NAME_CHARS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// 1 for the first device enrolled on the server, then 2, 3, ...; never reused.
    pub id: u64,
    pub user: String,
    /// The trimmed name.
    pub name: String,
    pub fingerprint: [u8; 32],
    pub enrolled_ms: u64,
    /// When the device's newest certificate was issued: at enrollment, then at each renewal.
    pub certificate_ms: u64,
    pub last_seen_ms: u64,
    pub revoked: bool,
}

impl Device {
    /// Whether it can still connect at `now_ms`: not revoked, and its certificate has not run out.
    pub fn can_connect(&self, now_ms: u64) -> bool {
        !self.revoked && now_ms.saturating_sub(self.certificate_ms) <= CERTIFICATE_LIFE_MS
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceError {
    /// The trimmed name is empty, longer than `MAX_NAME_CHARS`, or has a control character (`char::is_control`).
    BadName,
    /// The fingerprint belongs to a revoked device.
    Revoked,
    /// The fingerprint belongs to a live device (of any user).
    FingerprintInUse,
    /// The user already has `MAX_DEVICES` devices that are not revoked and whose certificate has not run out.
    TooMany,
    NoSuchDevice,
    /// The device belongs to another user.
    NotYours,
}

#[derive(Debug)]
pub struct Devices {
    next_id: u64,
    devices: Vec<Device>,
    by_fingerprint: HashMap<[u8; 32], usize>,
}

impl Default for Devices {
    fn default() -> Self {
        Self::new()
    }
}

impl Devices {
    pub fn new() -> Self {
        Self { next_id: 1, devices: Vec::new(), by_fingerprint: HashMap::new() }
    }

    /// Enroll a device for `user` at `now_ms` (its `enrolled_ms` and `last_seen_ms`). Checks, in order: `BadName`,
    /// `Revoked`, `FingerprintInUse`, `TooMany`. Returns the new id.
    pub fn enroll(&mut self, user: &str, name: &str, fingerprint: [u8; 32], now_ms: u64) -> Result<u64, DeviceError> {
        self.check_enroll(user, name, &fingerprint, now_ms)?;
        let trimmed = name.trim();
        let id = self.next_id;
        self.next_id += 1;
        let device = Device {
            id,
            user: user.to_string(),
            name: trimmed.to_string(),
            fingerprint,
            enrolled_ms: now_ms,
            certificate_ms: now_ms,
            last_seen_ms: now_ms,
            revoked: false,
        };
        let idx = self.devices.len();
        self.devices.push(device);
        self.by_fingerprint.insert(fingerprint, idx);
        Ok(id)
    }

    /// The id the next enrolled device will get.
    pub fn next_id(&self) -> u64 {
        self.next_id
    }

    /// What `enroll` would refuse at `now_ms`, in the same order, without changing anything; `Ok` is the id `enroll`
    /// would assign. The account store validates with this before it journals an activation.
    pub fn check_enroll(&self, user: &str, name: &str, fingerprint: &[u8; 32], now_ms: u64) -> Result<u64, DeviceError> {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > MAX_NAME_CHARS || trimmed.chars().any(|c| c.is_control()) {
            return Err(DeviceError::BadName);
        }
        if let Some(&idx) = self.by_fingerprint.get(fingerprint) {
            if self.devices[idx].revoked {
                return Err(DeviceError::Revoked);
            }
            return Err(DeviceError::FingerprintInUse);
        }
        if self.devices.iter().filter(|device| device.user == user && device.can_connect(now_ms)).count() >= MAX_DEVICES {
            return Err(DeviceError::TooMany);
        }
        Ok(self.next_id)
    }

    /// A connection presented this certificate fingerprint: the live device it belongs to, after setting its
    /// `last_seen_ms` to `now_ms` (never moved back: an earlier `now_ms` leaves it). `Revoked` for a revoked device,
    /// `NoSuchDevice` for an unknown fingerprint.
    pub fn authenticate(&mut self, fingerprint: &[u8; 32], now_ms: u64) -> Result<Device, DeviceError> {
        let idx = *self.by_fingerprint.get(fingerprint).ok_or(DeviceError::NoSuchDevice)?;
        if self.devices[idx].revoked {
            return Err(DeviceError::Revoked);
        }
        if now_ms > self.devices[idx].last_seen_ms {
            self.devices[idx].last_seen_ms = now_ms;
        }
        Ok(self.devices[idx].clone())
    }

    /// What `renew` would refuse, in the same order, without changing anything (task T242). Checks, in order:
    /// `NoSuchDevice`, `NotYours`, `Revoked`, `NoSuchDevice` when `kept` is not one of the device's fingerprints,
    /// `FingerprintInUse` when `fingerprint` already belongs to a device.
    pub fn check_renew(&self, user: &str, id: u64, fingerprint: &[u8; 32], kept: &[u8; 32]) -> Result<(), DeviceError> {
        if id == 0 || id as usize > self.devices.len() {
            return Err(DeviceError::NoSuchDevice);
        }
        let idx = id as usize - 1;
        if self.devices[idx].user != user {
            return Err(DeviceError::NotYours);
        }
        if self.devices[idx].revoked {
            return Err(DeviceError::Revoked);
        }
        if self.by_fingerprint.get(kept) != Some(&idx) {
            return Err(DeviceError::NoSuchDevice);
        }
        if self.by_fingerprint.contains_key(fingerprint) {
            return Err(DeviceError::FingerprintInUse);
        }
        Ok(())
    }

    /// Device `id` is known only by its newest certificate from now on (task T242).
    pub fn forget_previous(&mut self, id: u64) -> Result<(), DeviceError> {
        if id == 0 || id as usize > self.devices.len() {
            return Err(DeviceError::NoSuchDevice);
        }
        let idx = id as usize - 1;
        let newest = self.devices[idx].fingerprint;
        self.by_fingerprint.retain(|known, device| *device != idx || *known == newest);
        Ok(())
    }

    /// Device `id` of `user` has a new certificate, `fingerprint`, issued at `now_ms` (task T242). From now on the
    /// device is known by it and by `kept`, the certificate its request came in on; any other certificate it had is
    /// forgotten.
    pub fn renew(&mut self, user: &str, id: u64, fingerprint: [u8; 32], kept: [u8; 32], now_ms: u64) -> Result<(), DeviceError> {
        self.check_renew(user, id, &fingerprint, &kept)?;
        let idx = id as usize - 1;
        self.by_fingerprint.retain(|known, device| *device != idx || *known == kept);
        self.by_fingerprint.insert(fingerprint, idx);
        self.devices[idx].fingerprint = fingerprint;
        self.devices[idx].certificate_ms = now_ms;
        Ok(())
    }

    /// `user` revokes their own device `id`. Checks, in order: `NoSuchDevice`, `NotYours`. `Ok(true)` when it was live,
    /// `Ok(false)` when it was already revoked.
    pub fn revoke(&mut self, user: &str, id: u64) -> Result<bool, DeviceError> {
        if id == 0 || id as usize > self.devices.len() {
            return Err(DeviceError::NoSuchDevice);
        }
        let idx = id as usize - 1;
        if self.devices[idx].user != user {
            return Err(DeviceError::NotYours);
        }
        if self.devices[idx].revoked {
            return Ok(false);
        }
        self.devices[idx].revoked = true;
        Ok(true)
    }

    /// An administrator revokes every live device of `user`; returns how many.
    pub fn revoke_all(&mut self, user: &str) -> usize {
        let mut count = 0;
        for device in self.devices.iter_mut() {
            if device.user == user && !device.revoked {
                device.revoked = true;
                count += 1;
            }
        }
        count
    }

    /// The user's devices, live and revoked, by id.
    pub fn list(&self, user: &str) -> Vec<Device> {
        self.devices.iter().filter(|d| d.user == user).cloned().collect()
    }
}
