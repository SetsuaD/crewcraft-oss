//! The account store's changes as records (`account_store`, written to its own `journal::Journal` file, separate from
//! the room journal of `durable`). Each accepted change is exactly one record, so a change is on disk whole or not at
//! all. Issue #35.
//!
//! Wire format, integers big-endian; `str` is a `u32` byte length then that many bytes of UTF-8, at most `MAX_STR`;
//! `sealed` is `8 key id | 24 nonce | u32 length | ciphertext with tag` (length at most `MAX_SEALED`). A record is
//! `u8 tag | fields`:
//! - tag 1 `Created`: `u32 format | 8 key id`. Always the first record of a store.
//! - tag 2 `InviteIssued`: `str email | 32 bootstrap public key | u64 expires_ms | u64 now_ms`
//! - tag 3 `InviteRevoked`: `32 bootstrap public key`
//! - tag 4 `Activated`: `32 bootstrap public key | u8 new person (0 or 1) | [if 1: u8 has password (0 or 1) |
//!   [if 1: str password PHC] | sealed TOTP secret] | u64 device id | str device name | u32 length | the issued leaf
//!   certificate (DER, at most `MAX_CERT`) | 32 SHA-256 of its SubjectPublicKeyInfo | u64 accepted TOTP counter |
//!   u64 now_ms`. The device's certificate fingerprint is the SHA-256 of that exact leaf, so it is not stored twice.
//! - tag 5 `TotpAccepted`: `str email | u64 counter`
//! - tag 6 `PasswordChanged`: `str email | str password PHC`
//! - tag 7 `DeviceRevoked`: `str email | u64 device id` (also ends every session on that device)
//! - tag 8 `SessionCreated`: `32 SHA-256 of the session token | str email | u64 device id | u64 created_ms`
//! - tag 9 `SessionRevoked`: `32 SHA-256 of the session token`
//! - tag 10 `SignedIn`: `str email | u64 device id | u64 accepted TOTP counter | 32 SHA-256 of the session token |
//!   u64 created_ms`: a sign-in's counter and its session in ONE record, so issuance and replay defence agree after a
//!   crash.
//! - tag 11 `ExternalBound`: `str email | str issuer | str subject`: the person signs in through that external OpenID
//!   Connect provider as that subject (task T611b, SECURITY-DESIGN.md section 9). A later record re-binds.
//! - tag 12 `AuthorizationRecorded`: `str email | u8 has grant | [u8 count | count x str capability | u64 revision |
//!   u64 confirmed_at | u64 fresh_until] | u8 has denial | [u64 denied revision] | u64 highest revision |
//!   u64 next check`: the person's whole `crewcraft_authz::Record`, replacing the last one (task T611b).
//! - tag 13 `ActivatedExternal`: the fields of `Activated`, then `str issuer | str subject`: an activation through an
//!   external provider (task T611i, SECURITY-DESIGN.md section 9) and its binding in ONE record, so a person enrolled
//!   that way never exists unbound. A new person here has no password.
//! - tag 14 `DeviceRenewed` (task T242): `str email | u64 device id | u32 length | the new leaf certificate (DER, at
//!   most `MAX_CERT`) | 32 SHA-256 of its SubjectPublicKeyInfo | 32 SHA-256 of the certificate the request came in on |
//!   u64 now_ms`. The device is then admitted with the new certificate and with the one the request came in on, and
//!   with no other.
//! - tag 15 `RenewalSettled` (task T242): `str email | u64 device id`. The device connected with its new certificate,
//!   so the one its renewal came in on is no longer admitted.
//! - tag 16 `ServiceCreated` (task T620a): `str name | u64 now_ms`. A service account (`service`). A name is never
//!   used twice.
//! - tag 17 `ServiceEnrolled` (task T620a): `32 bootstrap public key | u64 device id | str device name | u32 length |
//!   the issued leaf certificate (DER, at most `MAX_CERT`) | 32 SHA-256 of its SubjectPublicKeyInfo | u64 now_ms`. A
//!   device of the service the redeemed invitation names. A service's invitation is an `InviteIssued` whose email is
//!   the service's address.
//! - tag 18 `ServiceRemoved` (task T620a): `str name`. Also revokes every device of the service and withdraws every
//!   invitation for it. The name stays taken.
//! - tag 19 `PersonReset` (task T468): `str email`. The person's password, authenticator and binding to an external
//!   provider are forgotten, every device of theirs is revoked, every session of theirs ends and their invitation is
//!   withdrawn. The next invitation for that address enrolls them as it did the first time.
//! - tag 20 `Moderator` (task T486): `str email | u8 on (0 or 1)`: whether the person is a moderator of the server.
//! - tag 21 `PersonExpected` (task T497): `str email`. The person has no account yet; others can write to them and put them
//!   in rooms. Their first enrollment, or a `PersonReset`, ends it.
//! - tag 22 `ServiceDirect` (task T552): `str name | u8 on (0 or 1)`: whether people may write to the service directly.
//! - tag 24 `Administrator` (task T572): `str email | u8 on (0 or 1)`: whether the person is an administrator of the server.
//! - tag 25 `Joining` (task T637): `u8 domains (0 to 10) | str domain, for each`, and unless there are none
//!   `bytes[32] bootstrap_pub | u64 made_ms | u64 expires_ms`: the link everybody at these domains may join with, in place
//!   of the one before. With no domains there is no link any more.
//! - tag 23 `ServiceLooks` (task T554): `str name | u8 on (0 or 1)`: whether the service may read rooms it is not in.
//!
//! A raw session token is never in a record: only its SHA-256.
//!
//! The person's email is NOT in `Activated`: it comes from the invitation the record redeems, so a client can never
//! choose whose account it joins.

use std::fmt;

use crewcraft_proto::message::CodecError;

use crewcraft_authz::{Capabilities, Capability, Grant, Record};

use crate::joining::{JoiningLink, MAX_DOMAINS};
use crate::seal::{KEY_ID_BYTES, NONCE_BYTES, Sealed, TAG_BYTES};

/// Longest string field, in bytes.
pub const MAX_STR: usize = 1 << 12;
/// Longest sealed ciphertext (with its tag), in bytes.
pub const MAX_SEALED: usize = crate::seal::MAX_PLAINTEXT + TAG_BYTES;
/// Longest issued leaf certificate, in bytes.
pub const MAX_CERT: usize = 16 * 1024;
/// The store format this code writes and reads.
pub const FORMAT: u32 = 1;

/// A first device's person, created by its activation.
#[derive(Clone, PartialEq, Eq)]
pub struct NewPerson {
    /// The Argon2id PHC string with the `own` password source; `None` with the `mailbox` source, which stores nothing.
    pub password_phc: Option<String>,
    pub totp: Sealed,
}

impl fmt::Debug for NewPerson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewPerson").field("own_password", &self.password_phc.is_some()).field("totp", &self.totp).finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum AccountOp {
    Created {
        format: u32,
        key_id: [u8; KEY_ID_BYTES],
    },
    InviteIssued {
        email: String,
        bootstrap_pub: [u8; 32],
        expires_ms: u64,
        now_ms: u64,
    },
    InviteRevoked {
        bootstrap_pub: [u8; 32],
    },
    Activated {
        bootstrap_pub: [u8; 32],
        new_person: Option<NewPerson>,
        device_id: u64,
        device_name: String,
        certificate: Vec<u8>,
        spki_sha256: [u8; 32],
        counter: u64,
        now_ms: u64,
    },
    TotpAccepted {
        email: String,
        counter: u64,
    },
    PasswordChanged {
        email: String,
        phc: String,
    },
    DeviceRevoked {
        email: String,
        device_id: u64,
    },
    SessionCreated {
        token_sha256: [u8; 32],
        email: String,
        device_id: u64,
        created_ms: u64,
    },
    SessionRevoked {
        token_sha256: [u8; 32],
    },
    SignedIn {
        email: String,
        device_id: u64,
        counter: u64,
        token_sha256: [u8; 32],
        created_ms: u64,
    },
    ExternalBound {
        email: String,
        issuer: String,
        subject: String,
    },
    AuthorizationRecorded {
        email: String,
        record: Record,
    },
    /// A device's new certificate for the key it already has (task T242). `kept` is the SHA-256 of the certificate
    /// the request came in on, which stays good beside the new one until `RenewalSettled`.
    DeviceRenewed {
        email: String,
        device_id: u64,
        certificate: Vec<u8>,
        spki_sha256: [u8; 32],
        kept: [u8; 32],
        now_ms: u64,
    },
    /// The device holds its new certificate: the one its renewal came in on is no longer admitted (task T242).
    RenewalSettled {
        email: String,
        device_id: u64,
    },
    /// A service account (task T620a).
    ServiceCreated {
        name: String,
        now_ms: u64,
    },
    /// A device of the service whose invitation `bootstrap_pub` redeems (task T620a). Like `Activated`, the account
    /// is not in the record: it comes from the invitation.
    ServiceEnrolled {
        bootstrap_pub: [u8; 32],
        device_id: u64,
        device_name: String,
        certificate: Vec<u8>,
        spki_sha256: [u8; 32],
        now_ms: u64,
    },
    /// The service is removed for good, with its devices and invitations (task T620a).
    ServiceRemoved {
        name: String,
    },
    /// The service may read rooms it is not in, or no longer (task T554).
    ServiceLooks {
        name: String,
        on: bool,
    },
    /// People may write to the service directly, or no longer (task T552).
    ServiceDirect {
        name: String,
        on: bool,
    },
    Moderator {
        email: String,
        on: bool,
    },
    /// Whether the person looks after the people of the server (task T572).
    Administrator {
        email: String,
        on: bool,
    },
    PersonExpected {
        email: String,
    },
    /// The link an organization's people join with, from now on; `None`: no longer any (task T637).
    Joining {
        link: Option<JoiningLink>,
    },
    /// The person starts over: only a new invitation lets them in again (task T468).
    PersonReset {
        email: String,
    },
    /// `Activated` through an external provider, with the person's binding to `(issuer, subject)` (task T611i).
    ActivatedExternal {
        bootstrap_pub: [u8; 32],
        new_person: Option<NewPerson>,
        device_id: u64,
        device_name: String,
        certificate: Vec<u8>,
        spki_sha256: [u8; 32],
        counter: u64,
        now_ms: u64,
        issuer: String,
        subject: String,
    },
}

impl AccountOp {
    /// The plain `Activated` an `ActivatedExternal` contains, and its binding; `None` for any other op.
    pub fn split_external(&self) -> Option<(AccountOp, &str, &str)> {
        let AccountOp::ActivatedExternal {
            bootstrap_pub,
            new_person,
            device_id,
            device_name,
            certificate,
            spki_sha256,
            counter,
            now_ms,
            issuer,
            subject,
        } = self
        else {
            return None;
        };
        let activated = AccountOp::Activated {
            bootstrap_pub: *bootstrap_pub,
            new_person: new_person.clone(),
            device_id: *device_id,
            device_name: device_name.clone(),
            certificate: certificate.clone(),
            spki_sha256: *spki_sha256,
            counter: *counter,
            now_ms: *now_ms,
        };
        Some((activated, issuer, subject))
    }
}

impl fmt::Debug for AccountOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AccountOp::Created { format, .. } => write!(f, "Created {{ format: {format}, .. }}"),
            AccountOp::InviteIssued { email, expires_ms, .. } => write!(f, "InviteIssued {{ email: {email:?}, expires_ms: {expires_ms}, .. }}"),
            AccountOp::InviteRevoked { .. } => f.write_str("InviteRevoked { .. }"),
            AccountOp::Activated { new_person, device_id, counter, .. } => {
                write!(f, "Activated {{ new_person: {}, device_id: {device_id}, counter: {counter}, .. }}", new_person.is_some())
            }
            AccountOp::ActivatedExternal { new_person, device_id, issuer, .. } => {
                write!(f, "ActivatedExternal {{ new_person: {}, device_id: {device_id}, issuer: {issuer:?}, .. }}", new_person.is_some())
            }
            AccountOp::TotpAccepted { email, counter } => write!(f, "TotpAccepted {{ email: {email:?}, counter: {counter} }}"),
            AccountOp::PasswordChanged { email, .. } => write!(f, "PasswordChanged {{ email: {email:?}, .. }}"),
            AccountOp::DeviceRevoked { email, device_id } => write!(f, "DeviceRevoked {{ email: {email:?}, device_id: {device_id} }}"),
            AccountOp::DeviceRenewed { email, device_id, .. } => write!(f, "DeviceRenewed {{ email: {email:?}, device_id: {device_id}, .. }}"),
            AccountOp::RenewalSettled { email, device_id } => write!(f, "RenewalSettled {{ email: {email:?}, device_id: {device_id} }}"),
            AccountOp::SessionCreated { email, device_id, .. } => write!(f, "SessionCreated {{ email: {email:?}, device_id: {device_id}, .. }}"),
            AccountOp::ServiceCreated { name, .. } => write!(f, "ServiceCreated {{ name: {name:?}, .. }}"),
            AccountOp::ServiceEnrolled { device_id, .. } => write!(f, "ServiceEnrolled {{ device_id: {device_id}, .. }}"),
            AccountOp::ServiceRemoved { name } => write!(f, "ServiceRemoved {{ name: {name:?} }}"),
            AccountOp::ServiceLooks { name, on } => write!(f, "ServiceLooks {{ name: {name:?}, on: {on} }}"),
            AccountOp::ServiceDirect { name, on } => write!(f, "ServiceDirect {{ name: {name:?}, on: {on} }}"),
            AccountOp::Moderator { email, on } => write!(f, "Moderator {{ email: {email:?}, on: {on} }}"),
            AccountOp::Administrator { email, on } => write!(f, "Administrator {{ email: {email:?}, on: {on} }}"),
            AccountOp::PersonExpected { email } => write!(f, "PersonExpected {{ email: {email:?} }}"),
            AccountOp::Joining { link } => write!(f, "Joining {{ domains: {:?}, .. }}", link.as_ref().map(|link| &link.domains)),
            AccountOp::PersonReset { email } => write!(f, "PersonReset {{ email: {email:?} }}"),
            AccountOp::SessionRevoked { .. } => f.write_str("SessionRevoked { .. }"),
            AccountOp::SignedIn { email, device_id, counter, .. } => {
                write!(f, "SignedIn {{ email: {email:?}, device_id: {device_id}, counter: {counter}, .. }}")
            }
            AccountOp::ExternalBound { email, issuer, .. } => write!(f, "ExternalBound {{ email: {email:?}, issuer: {issuer:?}, .. }}"),
            AccountOp::AuthorizationRecorded { email, record } => {
                write!(
                    f,
                    "AuthorizationRecorded {{ email: {email:?}, granted: {}, denied: {}, .. }}",
                    record.grant.is_some(),
                    record.denied_revision.is_some()
                )
            }
        }
    }
}

pub fn encode_account_op(op: &AccountOp) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    match op {
        AccountOp::Created { format, key_id } => {
            out.push(1);
            out.extend_from_slice(&format.to_be_bytes());
            out.extend_from_slice(key_id);
        }
        AccountOp::InviteIssued { email, bootstrap_pub, expires_ms, now_ms } => {
            out.push(2);
            put_str(&mut out, email)?;
            out.extend_from_slice(bootstrap_pub);
            out.extend_from_slice(&expires_ms.to_be_bytes());
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        AccountOp::InviteRevoked { bootstrap_pub } => {
            out.push(3);
            out.extend_from_slice(bootstrap_pub);
        }
        AccountOp::Activated { bootstrap_pub, new_person, device_id, device_name, certificate, spki_sha256, counter, now_ms } => {
            out.push(4);
            put_activation(
                &mut out,
                ActivationFields {
                    bootstrap_pub,
                    new_person,
                    device_id: *device_id,
                    device_name,
                    certificate,
                    spki_sha256,
                    counter: *counter,
                    now_ms: *now_ms,
                },
            )?;
        }
        AccountOp::ActivatedExternal {
            bootstrap_pub,
            new_person,
            device_id,
            device_name,
            certificate,
            spki_sha256,
            counter,
            now_ms,
            issuer,
            subject,
        } => {
            out.push(13);
            put_activation(
                &mut out,
                ActivationFields {
                    bootstrap_pub,
                    new_person,
                    device_id: *device_id,
                    device_name,
                    certificate,
                    spki_sha256,
                    counter: *counter,
                    now_ms: *now_ms,
                },
            )?;
            put_str(&mut out, issuer)?;
            put_str(&mut out, subject)?;
        }
        AccountOp::TotpAccepted { email, counter } => {
            out.push(5);
            put_str(&mut out, email)?;
            out.extend_from_slice(&counter.to_be_bytes());
        }
        AccountOp::PasswordChanged { email, phc } => {
            out.push(6);
            put_str(&mut out, email)?;
            put_str(&mut out, phc)?;
        }
        AccountOp::DeviceRevoked { email, device_id } => {
            out.push(7);
            put_str(&mut out, email)?;
            out.extend_from_slice(&device_id.to_be_bytes());
        }
        AccountOp::ServiceCreated { name, now_ms } => {
            out.push(16);
            put_str(&mut out, name)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        AccountOp::ServiceEnrolled { bootstrap_pub, device_id, device_name, certificate, spki_sha256, now_ms } => {
            if certificate.is_empty() || certificate.len() > MAX_CERT {
                return Err(CodecError::FieldLength);
            }
            out.push(17);
            out.extend_from_slice(bootstrap_pub);
            out.extend_from_slice(&device_id.to_be_bytes());
            put_str(&mut out, device_name)?;
            out.extend_from_slice(&(certificate.len() as u32).to_be_bytes());
            out.extend_from_slice(certificate);
            out.extend_from_slice(spki_sha256);
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        AccountOp::ServiceRemoved { name } => {
            out.push(18);
            put_str(&mut out, name)?;
        }
        AccountOp::ServiceDirect { name, on } | AccountOp::ServiceLooks { name, on } => {
            out.push(if matches!(op, AccountOp::ServiceLooks { .. }) { 23 } else { 22 });
            put_str(&mut out, name)?;
            out.push(u8::from(*on));
        }
        AccountOp::Moderator { email, on } | AccountOp::Administrator { email, on } => {
            out.push(if matches!(op, AccountOp::Moderator { .. }) { 20 } else { 24 });
            put_str(&mut out, email)?;
            out.push(u8::from(*on));
        }
        AccountOp::PersonExpected { email } => {
            out.push(21);
            put_str(&mut out, email)?;
        }
        AccountOp::Joining { link } => {
            out.push(25);
            let domains = link.as_ref().map(|link| link.domains.as_slice()).unwrap_or_default();
            out.push(u8::try_from(domains.len()).ok().filter(|count| usize::from(*count) <= MAX_DOMAINS).ok_or(CodecError::FieldLength)?);
            for domain in domains {
                put_str(&mut out, domain)?;
            }
            if let Some(JoiningLink { bootstrap_pub, made_ms, expires_ms, .. }) = link {
                out.extend_from_slice(bootstrap_pub);
                out.extend_from_slice(&made_ms.to_be_bytes());
                out.extend_from_slice(&expires_ms.to_be_bytes());
            }
        }
        AccountOp::PersonReset { email } => {
            out.push(19);
            put_str(&mut out, email)?;
        }
        AccountOp::RenewalSettled { email, device_id } => {
            out.push(15);
            put_str(&mut out, email)?;
            out.extend_from_slice(&device_id.to_be_bytes());
        }
        AccountOp::DeviceRenewed { email, device_id, certificate, spki_sha256, kept, now_ms } => {
            if certificate.is_empty() || certificate.len() > MAX_CERT {
                return Err(CodecError::FieldLength);
            }
            out.push(14);
            put_str(&mut out, email)?;
            out.extend_from_slice(&device_id.to_be_bytes());
            out.extend_from_slice(&(certificate.len() as u32).to_be_bytes());
            out.extend_from_slice(certificate);
            out.extend_from_slice(spki_sha256);
            out.extend_from_slice(kept);
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        AccountOp::SessionCreated { token_sha256, email, device_id, created_ms } => {
            out.push(8);
            out.extend_from_slice(token_sha256);
            put_str(&mut out, email)?;
            out.extend_from_slice(&device_id.to_be_bytes());
            out.extend_from_slice(&created_ms.to_be_bytes());
        }
        AccountOp::SessionRevoked { token_sha256 } => {
            out.push(9);
            out.extend_from_slice(token_sha256);
        }
        AccountOp::SignedIn { email, device_id, counter, token_sha256, created_ms } => {
            out.push(10);
            put_str(&mut out, email)?;
            out.extend_from_slice(&device_id.to_be_bytes());
            out.extend_from_slice(&counter.to_be_bytes());
            out.extend_from_slice(token_sha256);
            out.extend_from_slice(&created_ms.to_be_bytes());
        }
        AccountOp::ExternalBound { email, issuer, subject } => {
            out.push(11);
            put_str(&mut out, email)?;
            put_str(&mut out, issuer)?;
            put_str(&mut out, subject)?;
        }
        AccountOp::AuthorizationRecorded { email, record } => {
            out.push(12);
            put_str(&mut out, email)?;
            match &record.grant {
                None => out.push(0),
                Some(grant) => {
                    out.push(1);
                    let names = grant.capabilities.names();
                    out.push(u8::try_from(names.len()).map_err(|_| CodecError::FieldLength)?);
                    for name in names {
                        put_str(&mut out, name)?;
                    }
                    out.extend_from_slice(&grant.revision.to_be_bytes());
                    out.extend_from_slice(&grant.confirmed_at.to_be_bytes());
                    out.extend_from_slice(&grant.fresh_until.to_be_bytes());
                }
            }
            match record.denied_revision {
                None => out.push(0),
                Some(denied) => {
                    out.push(1);
                    out.extend_from_slice(&denied.to_be_bytes());
                }
            }
            out.extend_from_slice(&record.highest_revision.to_be_bytes());
            out.extend_from_slice(&record.next_check_at.to_be_bytes());
        }
    }
    Ok(out)
}

/// The fields `Activated` and `ActivatedExternal` share, in their order on disk.
struct ActivationFields<'a> {
    bootstrap_pub: &'a [u8; 32],
    new_person: &'a Option<NewPerson>,
    device_id: u64,
    device_name: &'a str,
    certificate: &'a [u8],
    spki_sha256: &'a [u8; 32],
    counter: u64,
    now_ms: u64,
}

/// Write the shared activation fields, in their order on disk.
fn put_activation(out: &mut Vec<u8>, fields: ActivationFields<'_>) -> Result<(), CodecError> {
    let ActivationFields { bootstrap_pub, new_person, device_id, device_name, certificate, spki_sha256, counter, now_ms } = fields;
    out.extend_from_slice(bootstrap_pub);
    match new_person {
        None => out.push(0),
        Some(person) => {
            out.push(1);
            match &person.password_phc {
                None => out.push(0),
                Some(phc) => {
                    out.push(1);
                    put_str(out, phc)?;
                }
            }
            put_sealed(out, &person.totp)?;
        }
    }
    out.extend_from_slice(&device_id.to_be_bytes());
    put_str(out, device_name)?;
    if certificate.is_empty() || certificate.len() > MAX_CERT {
        return Err(CodecError::FieldLength);
    }
    out.extend_from_slice(&(certificate.len() as u32).to_be_bytes());
    out.extend_from_slice(certificate);
    out.extend_from_slice(spki_sha256);
    out.extend_from_slice(&counter.to_be_bytes());
    out.extend_from_slice(&now_ms.to_be_bytes());
    Ok(())
}

/// Read the fields `put_activation` wrote, as an `Activated`.
fn read_activation(r: &mut Reader<'_>) -> Result<AccountOp, CodecError> {
    let bootstrap_pub = r.array()?;
    let new_person = match r.u8()? {
        0 => None,
        1 => {
            let password_phc = match r.u8()? {
                0 => None,
                1 => Some(r.str()?),
                other => return Err(CodecError::BadKind(other)),
            };
            Some(NewPerson { password_phc, totp: r.sealed()? })
        }
        other => return Err(CodecError::BadKind(other)),
    };
    Ok(AccountOp::Activated {
        bootstrap_pub,
        new_person,
        device_id: r.u64()?,
        device_name: r.str()?,
        certificate: r.cert()?,
        spki_sha256: r.array()?,
        counter: r.u64()?,
        now_ms: r.u64()?,
    })
}

pub fn decode_account_op(bytes: &[u8]) -> Result<AccountOp, CodecError> {
    let mut r = Reader { bytes, pos: 0 };
    let tag = r.u8()?;
    let op = match tag {
        1 => AccountOp::Created { format: r.u32()?, key_id: r.array()? },
        2 => AccountOp::InviteIssued { email: r.str()?, bootstrap_pub: r.array()?, expires_ms: r.u64()?, now_ms: r.u64()? },
        3 => AccountOp::InviteRevoked { bootstrap_pub: r.array()? },
        4 => read_activation(&mut r)?,
        13 => match read_activation(&mut r)? {
            AccountOp::Activated { bootstrap_pub, new_person, device_id, device_name, certificate, spki_sha256, counter, now_ms } => {
                AccountOp::ActivatedExternal {
                    bootstrap_pub,
                    new_person,
                    device_id,
                    device_name,
                    certificate,
                    spki_sha256,
                    counter,
                    now_ms,
                    issuer: r.str()?,
                    subject: r.str()?,
                }
            }
            _ => return Err(CodecError::BadKind(13)),
        },
        5 => AccountOp::TotpAccepted { email: r.str()?, counter: r.u64()? },
        6 => AccountOp::PasswordChanged { email: r.str()?, phc: r.str()? },
        7 => AccountOp::DeviceRevoked { email: r.str()?, device_id: r.u64()? },
        14 => AccountOp::DeviceRenewed {
            email: r.str()?,
            device_id: r.u64()?,
            certificate: r.cert()?,
            spki_sha256: r.array()?,
            kept: r.array()?,
            now_ms: r.u64()?,
        },
        15 => AccountOp::RenewalSettled { email: r.str()?, device_id: r.u64()? },
        16 => AccountOp::ServiceCreated { name: r.str()?, now_ms: r.u64()? },
        17 => AccountOp::ServiceEnrolled {
            bootstrap_pub: r.array()?,
            device_id: r.u64()?,
            device_name: r.str()?,
            certificate: r.cert()?,
            spki_sha256: r.array()?,
            now_ms: r.u64()?,
        },
        18 => AccountOp::ServiceRemoved { name: r.str()? },
        19 => AccountOp::PersonReset { email: r.str()? },
        20 | 22..=24 => {
            let who = r.str()?;
            let on = match r.u8()? {
                0 => false,
                1 => true,
                other => return Err(CodecError::BadKind(other)),
            };
            match tag {
                20 => AccountOp::Moderator { email: who, on },
                22 => AccountOp::ServiceDirect { name: who, on },
                24 => AccountOp::Administrator { email: who, on },
                _ => AccountOp::ServiceLooks { name: who, on },
            }
        }
        21 => AccountOp::PersonExpected { email: r.str()? },
        25 => {
            let count = r.u8()?;
            if usize::from(count) > MAX_DOMAINS {
                return Err(CodecError::FieldLength);
            }
            let domains = (0..count).map(|_| r.str()).collect::<Result<Vec<_>, _>>()?;
            let link = match count {
                0 => None,
                _ => Some(JoiningLink { domains, bootstrap_pub: r.array()?, made_ms: r.u64()?, expires_ms: r.u64()? }),
            };
            AccountOp::Joining { link }
        }
        8 => AccountOp::SessionCreated { token_sha256: r.array()?, email: r.str()?, device_id: r.u64()?, created_ms: r.u64()? },
        9 => AccountOp::SessionRevoked { token_sha256: r.array()? },
        10 => AccountOp::SignedIn { email: r.str()?, device_id: r.u64()?, counter: r.u64()?, token_sha256: r.array()?, created_ms: r.u64()? },
        11 => AccountOp::ExternalBound { email: r.str()?, issuer: r.str()?, subject: r.str()? },
        12 => {
            let email = r.str()?;
            let grant = match r.u8()? {
                0 => None,
                1 => {
                    let count = r.u8()?;
                    let mut names = Vec::with_capacity(usize::from(count));
                    for _ in 0..count {
                        let name = r.str()?;
                        // A stored record names only capabilities this code knows: anything else is corruption.
                        if Capability::parse(&name).is_none() {
                            return Err(CodecError::FieldLength);
                        }
                        names.push(name);
                    }
                    let capabilities = Capabilities::from_names(names.iter().map(String::as_str));
                    Some(Grant { capabilities, revision: r.u64()?, confirmed_at: r.u64()?, fresh_until: r.u64()? })
                }
                other => return Err(CodecError::BadKind(other)),
            };
            let denied_revision = match r.u8()? {
                0 => None,
                1 => Some(r.u64()?),
                other => return Err(CodecError::BadKind(other)),
            };
            let record = Record { grant, denied_revision, highest_revision: r.u64()?, next_check_at: r.u64()? };
            AccountOp::AuthorizationRecorded { email, record }
        }
        other => return Err(CodecError::BadKind(other)),
    };
    if r.pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok(op)
}

fn put_str(out: &mut Vec<u8>, s: &str) -> Result<(), CodecError> {
    if s.len() > MAX_STR {
        return Err(CodecError::FieldLength);
    }
    out.extend_from_slice(&(s.len() as u32).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn put_sealed(out: &mut Vec<u8>, sealed: &Sealed) -> Result<(), CodecError> {
    if sealed.ciphertext.len() > MAX_SEALED {
        return Err(CodecError::FieldLength);
    }
    out.extend_from_slice(&sealed.key_id);
    out.extend_from_slice(&sealed.nonce);
    out.extend_from_slice(&(sealed.ciphertext.len() as u32).to_be_bytes());
    out.extend_from_slice(&sealed.ciphertext);
    Ok(())
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], CodecError> {
        let end = self.pos.checked_add(n).ok_or(CodecError::Truncated)?;
        let slice = self.bytes.get(self.pos..end).ok_or(CodecError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }
    fn u8(&mut self) -> Result<u8, CodecError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, CodecError> {
        Ok(u32::from_be_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64, CodecError> {
        Ok(u64::from_be_bytes(self.array()?))
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], CodecError> {
        self.take(N)?.try_into().map_err(|_| CodecError::Truncated)
    }
    fn str(&mut self) -> Result<String, CodecError> {
        let len = self.u32()? as usize;
        if len > MAX_STR {
            return Err(CodecError::FieldLength);
        }
        String::from_utf8(self.take(len)?.to_vec()).map_err(|_| CodecError::BadUtf8)
    }
    fn cert(&mut self) -> Result<Vec<u8>, CodecError> {
        let len = self.u32()? as usize;
        if !(1..=MAX_CERT).contains(&len) {
            return Err(CodecError::FieldLength);
        }
        Ok(self.take(len)?.to_vec())
    }
    fn sealed(&mut self) -> Result<Sealed, CodecError> {
        let key_id = self.array::<KEY_ID_BYTES>()?;
        let nonce = self.array::<NONCE_BYTES>()?;
        let len = self.u32()? as usize;
        if !(TAG_BYTES..=MAX_SEALED).contains(&len) {
            return Err(CodecError::FieldLength);
        }
        Ok(Sealed { key_id, nonce, ciphertext: self.take(len)?.to_vec() })
    }
}
