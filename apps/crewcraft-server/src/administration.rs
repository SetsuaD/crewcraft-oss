//! What an administrator of the server does from the app about its people (task T572).
//!
//! Owns: `administer`, who may do it to whom, and the frames that answer it. Called by: `stored_device_auth`, with the account
//! store held after the session was checked, and `device_session`. Does not own: the rules of accounts (`account_store`), or
//! issuing an invitation (`lab_admin::invite`).
//!
//! Whether somebody is an administrator is looked up for each request. They cannot change themselves this way, nor another
//! administrator or a moderator: whoever gets hold of one administrator's device can then not lock the others out, or become
//! somebody who reads everything. Those people are looked after with the commands on the server.
//!
//! Each change is written to the audit log before it is made, in the words of `person_admin` and with the administrator's name.
//! What cannot be written there is not done.

use crewcraft_accounts::identity::normalize_email;
use crewcraft_proto::administration::{AdminAct, AdminAnswer, Invitation, Listed, MAX_LISTED, Standing, encode_administration};
use crewcraft_proto::devices::{OwnDevice, encode_devices};
use crewcraft_proto::frame;
use crewcraft_proto::message::CodecError;
use crewcraft_proto::request::{Response, encode_response};
use crewcraft_server_core::account_store::{AccountStore, AppendLog};
use crewcraft_server_core::dispatch::{E_BAD_TEXT, E_CONFLICT, E_NO_SUCH_DEVICE, E_NO_SUCH_PERSON, E_NOT_ALLOWED, E_OTHER};
use crewcraft_server_core::service;

use crate::audit_file::Audit;
use crate::lab_admin::{self, DisplayFailed, IssuedCode, ProtectedDisplay};

/// What came of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Administered {
    Answer(AdminAnswer),
    Devices(Vec<OwnDevice>),
    /// How much changed; 0 when it was so already.
    Done(u64),
    /// Nothing was done, for the reason of this code.
    Refused(u16),
}

/// Whoever asks, and what the server knows besides the accounts.
pub struct Asking<'a> {
    pub user: &'a str,
    /// Whether an external authorizer decides who may use the server.
    pub authorizer: bool,
    /// Whether people sign in through their organization.
    pub organization: bool,
    pub audit: Option<&'a Audit>,
    pub now_ms: u64,
}

struct Captured(Option<String>);

impl ProtectedDisplay for Captured {
    fn show(&mut self, issued: &IssuedCode<'_>) -> Result<(), DisplayFailed> {
        self.0 = Some(issued.code().to_owned());
        Ok(())
    }
}

/// Do `act` for `asking.user`, if they are an administrator.
pub fn administer<L: AppendLog>(accounts: &mut AccountStore<L>, asking: &Asking<'_>, act: &AdminAct) -> Administered {
    if !accounts.administers(asking.user, asking.authorizer) {
        return Administered::Refused(E_NOT_ALLOWED);
    }
    carry_out(accounts, asking, act).unwrap_or_else(Administered::Refused)
}

fn carry_out<L: AppendLog>(accounts: &mut AccountStore<L>, asking: &Asking<'_>, act: &AdminAct) -> Result<Administered, u16> {
    let record = |parts: &[&str]| {
        let written = asking.audit.is_some_and(|audit| audit.record(asking.user, parts, asking.now_ms).is_ok());
        if written { Ok(()) } else { Err(E_OTHER) }
    };
    let address = |person: &str| -> Result<String, u16> {
        match normalize_email(person) {
            Ok(address) if service::name_of(&address).is_none() => Ok(address),
            _ => Err(E_BAD_TEXT),
        }
    };
    let touch = |accounts: &AccountStore<L>, person: &str| -> Result<String, u16> {
        let person = address(person)?;
        let has_role = person == asking.user || accounts.administers(&person, asking.authorizer) || accounts.moderates(&person, asking.authorizer);
        if has_role { Err(E_NOT_ALLOWED) } else { Ok(person) }
    };
    match act {
        AdminAct::People { contains, after } => Ok(Administered::Answer(people(accounts, asking, contains, after))),
        AdminAct::Devices { person } => Ok(Administered::Devices(accounts.own_devices(&address(person)?, asking.now_ms))),
        AdminAct::Add { person } => {
            let person = address(person)?;
            if accounts.expects(&person) {
                return Ok(Administered::Done(0));
            }
            if accounts.knows(&person) {
                return Err(E_CONFLICT);
            }
            record(&["person.add", &person])?;
            accounts.expect_person(&person).map(|added| Administered::Done(u64::from(added))).map_err(|_| E_OTHER)
        }
        AdminAct::Invite { person } => {
            let person = touch(accounts, person)?;
            record(&["person.invite", &person])?;
            let mut shown = Captured(None);
            let receipt = lab_admin::invite(accounts, &person, None, asking.now_ms, &mut shown).map_err(|_| E_OTHER)?;
            let code = shown.0.ok_or(E_OTHER)?;
            let invitation = Invitation { code, expires_ms: receipt.expires_ms, organization: asking.organization };
            Ok(Administered::Answer(AdminAnswer::Invitation(invitation)))
        }
        AdminAct::RemoveDevice { person, device } => {
            let person = touch(accounts, person)?;
            if !accounts.devices_of(&person).iter().any(|one| one.id == *device && !one.revoked) {
                return Err(E_NO_SUCH_DEVICE);
            }
            record(&["device.revoke", &person, &device.to_string()])?;
            accounts.revoke_device(&person, *device).map(|done| Administered::Done(u64::from(done))).map_err(|_| E_OTHER)
        }
        AdminAct::StartOver { person } => {
            let person = touch(accounts, person)?;
            if !accounts.knows(&person) && !accounts.invited(&person) {
                return Err(E_NO_SUCH_PERSON);
            }
            record(&["person.reset", &person])?;
            accounts.reset_person(&person).map(|devices| Administered::Done(devices as u64)).map_err(|_| E_OTHER)
        }
    }
}

/// Those whose address contains `contains`, after the address `after`, services left out.
fn people<L: AppendLog>(accounts: &AccountStore<L>, asking: &Asking<'_>, contains: &str, after: &str) -> AdminAnswer {
    let contains = contains.trim().to_lowercase();
    let mut all: Vec<&str> = accounts.emails().chain(accounts.expected()).chain(accounts.all_invited()).collect();
    all.retain(|address| *address > after && address.contains(&contains) && service::name_of(address).is_none());
    all.sort_unstable();
    all.dedup();
    let listed = |address: &&str| {
        let devices = accounts.own_devices(address, asking.now_ms).len();
        let standing = match (accounts.person(address).is_some(), devices) {
            (false, _) => Standing::ToCome,
            (true, 0) => Standing::NoDevice,
            (true, _) => Standing::Active,
        };
        Listed {
            address: (*address).to_owned(),
            standing,
            devices: u16::try_from(devices).unwrap_or(u16::MAX),
            moderator: accounts.moderates(address, asking.authorizer),
            administrator: accounts.administers(address, asking.authorizer),
        }
    };
    AdminAnswer::People { people: all.iter().take(MAX_LISTED).map(listed).collect(), more: all.len() > MAX_LISTED }
}

/// The frames answering request `id`.
pub fn frames(id: u32, done: &Administered) -> Result<Vec<u8>, CodecError> {
    let (response, follows) = match done {
        Administered::Answer(answer) => {
            let count = if let AdminAnswer::People { people, .. } = answer { people.len() } else { 1 };
            (Response::Ok { cursor: count as u64 }, Some(encode_administration(id, answer)?))
        }
        Administered::Devices(devices) => (Response::Ok { cursor: devices.len() as u64 }, Some(encode_devices(id, devices)?)),
        Administered::Done(changed) => (Response::Ok { cursor: *changed }, None),
        Administered::Refused(code) => (Response::Error { code: *code, detail: "that was not done".to_owned() }, None),
    };
    let mut out = Vec::new();
    for payload in [Some(encode_response(id, &response)?), follows].into_iter().flatten() {
        out.extend(frame::encode(&payload).map_err(|_| CodecError::FieldLength)?);
    }
    Ok(out)
}
