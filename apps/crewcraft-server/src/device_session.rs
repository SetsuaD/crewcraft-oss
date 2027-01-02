//! Serve one CrewCraft connection after the transport has verified its enrolled device. Task T214.
//!
//! A service account's device (task T620e, `serve_service`) has no sign-in: its certificate is its credential, its
//! first frame is the `Hello`, and the device is admitted again before every frame, so a revoked device or a removed
//! service stops at its next request. What such a connection may ask is `Connection::for_service`'s allow-list.

use std::io::{self, Read, Write};
use std::sync::Mutex;

use crewcraft_proto::devices::{OwnDevice, encode_devices};
use crewcraft_proto::frame::{self, MAX_FRAME};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{Response, encode_answer, encode_response};
use crewcraft_proto::signin::{
    self, CODE_LEN, MAX_AUTH_CODE_BYTES, MAX_EMAIL_BYTES, MAX_PASSWORD_BYTES, MAX_REDIRECT_BYTES, MAX_VERIFIER_LEN, Opening, SignIn,
};
use crewcraft_server_core::connection::{AppAsk, DevicesAsk, PendingApp, PendingDevices, PendingOffer, PendingRenewal};
use crewcraft_server_core::durable::{DurableServer, Moderated};
use crewcraft_server_core::look_into::Looked;
use crewcraft_server_core::new_room::{Nobody, People};
use crewcraft_server_core::session::{DurableSessionError, Phase, Session};
use sha2::{Digest, Sha256};

use crate::administration::{self, Administered};

const PASSWORD_SIGN_IN_FRAME: usize = 1 + 2 + MAX_EMAIL_BYTES + 2 + MAX_PASSWORD_BYTES + CODE_LEN;
/// The largest `FinishExternal` opening (task T611a): code, verifier and redirect URI, each with a `u16` length.
const FINISH_EXTERNAL_FRAME: usize = 1 + 2 + MAX_AUTH_CODE_BYTES + 2 + MAX_VERIFIER_LEN + 2 + MAX_REDIRECT_BYTES;
const MAX_SIGN_IN_FRAME: usize = if PASSWORD_SIGN_IN_FRAME > FINISH_EXTERNAL_FRAME { PASSWORD_SIGN_IN_FRAME } else { FINISH_EXTERNAL_FRAME };

/// An account session committed to durable storage by the server.
pub struct CommittedSignIn<Handle> {
    pub user: String,
    pub token: String,
    pub session: Handle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    Unavailable,
    UnauthorizedDevice,
}

/// Authentication bound to the device identity verified by the transport. The wire supplies only the T152 fields.
pub trait DeviceAuth {
    type Session;

    /// Return the canonical user, token, and handle only after the account session is committed.
    /// An ordinary credential failure returns `Ok(None)`; an ineligible device or unavailable store returns an error.
    fn sign_in(&self, credentials: SignIn<'_>, now_ms: u64) -> Result<Option<CommittedSignIn<Self::Session>>, AuthError>;

    /// Reopen the session `token` belongs to, for this same device (task T240): the session must still be within its
    /// absolute lifetime, however long it was idle. `Ok(None)` refuses it. The default refuses every resume.
    fn resume(&self, token: &str, now_ms: u64) -> Result<Option<CommittedSignIn<Self::Session>>, AuthError> {
        let _ = (token, now_ms);
        Ok(None)
    }

    /// End the session `token` belongs to, if it is this device's (task T240). False if there was none to end. The
    /// default ends nothing.
    fn end(&self, token: &str, now_ms: u64) -> Result<bool, AuthError> {
        let _ = (token, now_ms);
        Ok(false)
    }

    /// Begin a sign-in through the server's external identity provider for this device (task T611e). `Ok(None)` when
    /// the server has none, or refuses; the default has none.
    fn begin_external(&self, now_ms: u64) -> Result<Option<crate::external_signin::Start>, AuthError> {
        let _ = now_ms;
        Ok(None)
    }

    /// Finish it with the code from the loopback redirect, the PKCE verifier and that redirect URI (task T611e).
    /// `Ok(None)` refuses; the default refuses.
    fn finish_external(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
        now_ms: u64,
    ) -> Result<Option<CommittedSignIn<Self::Session>>, AuthError> {
        let _ = (code, verifier, redirect_uri, now_ms);
        Ok(None)
    }

    /// Check that this session and its device remain authorized at `now_ms` and hold that authorization throughout
    /// `action`. A revoked or expired session returns `Ok(None)` without calling `action`.
    fn with_live_session<T>(&self, session: &Self::Session, now_ms: u64, action: impl FnOnce() -> T) -> Result<Option<T>, AuthError>;

    /// As `with_live_session`, and `action` is given the people with an account here (task T317): the ones the session
    /// was checked against, while they are still held, so `action` must not lock the accounts itself. The default has
    /// nobody.
    fn with_live_people<T>(&self, session: &Self::Session, now_ms: u64, action: impl FnOnce(&dyn People) -> T) -> Result<Option<T>, AuthError> {
        self.with_live_session(session, now_ms, || action(&Nobody))
    }

    /// A new certificate for this device's own key, from the request `csr` (task T242), recorded before it is
    /// returned. `Ok(None)` when the session is no longer live, as `with_live_session`. The default renews nothing.
    fn renew(&self, session: &Self::Session, csr: &[u8], now_ms: u64) -> Result<Option<Renewal>, AuthError> {
        let _ = (session, csr, now_ms);
        Ok(Some(Renewal::Refused))
    }

    /// The newer version of the app for one of `version` on `platform` (task T413a). The default knows of none.
    fn app_offer(&self, platform: &str, version: &str) -> Option<crewcraft_proto::app_update::Offer> {
        let _ = (platform, version);
        None
    }

    /// Some bytes of a newer version of the app (task T598). The default has none.
    fn app_part(&self, part: &crewcraft_proto::app_update::PackagePart) -> Option<Vec<u8>> {
        let _ = part;
        None
    }

    /// How the app of somebody in `groups` is to look (task T653). The default says nothing of it.
    fn server_look(&self, groups: &[String]) -> crewcraft_proto::server_look::ServerLook {
        let _ = groups;
        crewcraft_proto::server_look::ServerLook::default()
    }

    /// Whether the server looks behind links (task T579). The default does not.
    fn looks_at_links(&self) -> bool {
        false
    }

    /// What is behind `addresses`, as far as it is known now, for `user` (task T579), with no lock held.
    fn behind_links(&self, user: &str, addresses: &[String], now_ms: u64) -> Vec<crewcraft_proto::link_previews::Looked> {
        let _ = (user, now_ms);
        vec![crewcraft_proto::link_previews::Looked::Nothing; addresses.len()]
    }

    /// Whether there is somewhere to send what people say about the app (task T506). The default has nowhere.
    fn takes_feedback(&self) -> bool {
        false
    }

    /// Pass on what `user` says about the app (task T506), with no lock held.
    fn pass_on(&self, user: &str, feedback: &crewcraft_proto::feedback::Feedback, now_ms: u64) -> crewcraft_proto::feedback::Answer {
        let _ = (user, feedback, now_ms);
        crewcraft_proto::feedback::Answer::Unreachable
    }

    /// List the person's own devices, or end some of them (task T469). `Ok(None)` when the session is no longer live, as
    /// `with_live_session`. The default knows of none and ends none.
    fn own_devices(&self, session: &Self::Session, ask: DevicesAsk, now_ms: u64) -> Result<Option<DevicesAnswer>, AuthError> {
        let _ = (session, ask, now_ms);
        Ok(Some(DevicesAnswer::NoSuchDevice))
    }

    /// Whether this person is an administrator of the server (task T572). The default knows of none.
    fn administers(&self) -> bool {
        false
    }

    /// Do what an administrator asks about the server's people (task T572). `Ok(None)` when the session is no longer live, as
    /// `with_live_session`. The default refuses.
    fn administer(
        &self,
        session: &Self::Session,
        act: &crewcraft_proto::administration::AdminAct,
        rooms: &Mutex<DurableServer>,
        now_ms: u64,
    ) -> Result<Option<Administered>, AuthError> {
        let _ = (session, act, rooms, now_ms);
        Ok(Some(Administered::Refused(crewcraft_server_core::dispatch::E_NOT_ALLOWED)))
    }

    /// The enrolled device the transport verified, when known: media credentials name it (task T360b2).
    fn device(&self) -> Option<u64> {
        None
    }

    /// The service account this device belongs to, as its address (task T620e); `None` for a person's device, and by
    /// default.
    fn service(&self) -> Option<&str> {
        None
    }

    /// A request on this service's connection was refused with `code` (task T620j). The default counts nothing.
    fn service_refused(&self, code: u16) {
        let _ = code;
    }

    /// This person deleted a message someone else wrote (task T477). The default records nothing.
    fn moderated(&self, deleted: &Moderated, now_ms: u64) {
        let _ = (deleted, now_ms);
    }

    /// This moderator read what others wrote (task T495): whether the audit log has it now. The default records nothing.
    fn looked(&self, looked: &Looked, now_ms: u64) -> bool {
        let _ = (looked, now_ms);
        false
    }

    /// For a service's device: check that it is still admitted at `now_ms` and hold that through `action`. A revoked
    /// device, a removed service or a certificate past its end returns `Ok(None)` without calling `action`, which gets
    /// the server's people: whom a notice may go to (task T621). The default admits none.
    fn with_live_service<T>(&self, now_ms: u64, action: impl FnOnce(&dyn People) -> T) -> Result<Option<T>, AuthError> {
        let _ = (now_ms, action);
        Ok(None)
    }

    /// As `renew`, for a service's device, which has no session (task T620h): `Ok(None)` when the device is no longer
    /// admitted, as `with_live_service`. The default renews nothing.
    fn renew_service(&self, csr: &[u8], now_ms: u64) -> Result<Option<Renewal>, AuthError> {
        let _ = (csr, now_ms);
        Ok(Some(Renewal::Refused))
    }

    /// Whether a session ended because the person's access was withdrawn (the authorizer refused them, task T611j),
    /// rather than for an ordinary reason such as signing out or an expired certificate (task T360b4).
    fn revoked(&self) -> bool {
        false
    }
}

/// What became of a device's request for a new certificate (task T242).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Renewal {
    /// Recorded: the device may hold it.
    Issued {
        certificate: Vec<u8>,
        issuer_certificate: Vec<u8>,
        /// Its end, Unix seconds.
        not_after: u64,
    },
    /// The device's certificate is too new to be renewed again.
    TooSoon,
    /// The request is not a valid request for this device's own key, or this server renews nothing.
    Refused,
}

/// What came of a person's question about their own devices (task T469).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevicesAnswer {
    Listed(Vec<OwnDevice>),
    /// How many devices were signed out or removed.
    Ended(u64),
    /// The person has no such device, or it was removed already.
    NoSuchDevice,
    /// The device that asks does not end itself this way.
    ThisDevice,
    /// An invitation for another device (task T630).
    Invited(crewcraft_proto::administration::Invitation),
    /// Nothing was done, for the reason of this code.
    Refused(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceSessionError {
    Transport(io::ErrorKind),
    InvalidSignIn,
    Auth(AuthError),
    InvalidSignInReply,
    SessionEnded,
    RoomsUnavailable,
    Chat(DurableSessionError),
    /// A relayed offer's answer could not be encoded (task T360b6).
    InvalidOfferReply,
    /// A renewed certificate's answer could not be encoded (task T242).
    InvalidRenewalReply,
    /// The answer about a newer app could not be encoded (task T413a).
    InvalidAppReply,
    /// The answer about the person's devices could not be encoded (task T469).
    InvalidDevicesReply,
    /// The answer to an administrator could not be encoded (task T572).
    InvalidAdministrationReply,
    /// The answer to feedback could not be encoded (task T506).
    InvalidFeedbackReply,
    /// The answer about links could not be encoded (task T579).
    InvalidLinkPreviews,
    /// What a moderator read cannot be written to the audit log, so they get nothing (task T495).
    AuditUnavailable,
}

impl From<io::Error> for DeviceSessionError {
    fn from(error: io::Error) -> Self {
        Self::Transport(error.kind())
    }
}

/// Where a participant's WebRTC offer goes (task T360b6): the media server, over the chat server's control connection.
pub trait MediaRelay: Send + Sync {
    /// Relay `offer` with its `credential` for `call` and wait for the media server's SDP answer, or why there is none.
    fn join(&self, call: u64, credential: &[u8], offer: &str) -> Result<String, RelayRefusal>;
}

/// Why a relayed offer has no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayRefusal {
    /// The media server refused it, with one of `crewcraft_proto::media_control::REFUSED_*`.
    Refused(u8),
    /// The media server could not be reached in time.
    Unavailable,
}

/// The frames answering `offer`: `Ok` with the call's id and the answer frame, or an `Error` that says why not.
fn answer_offer(relay: Option<&dyn MediaRelay>, offer: &PendingOffer) -> Result<Vec<u8>, DeviceSessionError> {
    use crewcraft_proto::media_control::{REFUSED_CALL_FULL, REFUSED_CREDENTIAL, REFUSED_OFFER, REFUSED_WRONG_CALL};
    use crewcraft_server_core::dispatch::{E_NOT_ALLOWED, E_OTHER};
    let relayed = relay.map_or(Err(RelayRefusal::Unavailable), |relay| relay.join(offer.call, &offer.credential, &offer.offer));
    let frame = |payload: Result<Vec<u8>, crewcraft_proto::message::CodecError>| -> Result<Vec<u8>, DeviceSessionError> {
        frame::encode(&payload.map_err(|_| DeviceSessionError::InvalidOfferReply)?).map_err(|_| DeviceSessionError::InvalidOfferReply)
    };
    let refusal = |code: u16, detail: &str| frame(encode_response(offer.id, &Response::Error { code, detail: detail.to_owned() }));
    match relayed {
        Ok(answer) => {
            let mut out = frame(encode_response(offer.id, &Response::Ok { cursor: offer.call }))?;
            out.extend(frame(encode_answer(offer.id, &answer))?);
            Ok(out)
        }
        Err(RelayRefusal::Refused(reason)) => refusal(
            E_NOT_ALLOWED,
            match reason {
                REFUSED_CREDENTIAL => "the media server refused the credential",
                REFUSED_OFFER => "the media server refused the offer",
                REFUSED_WRONG_CALL => "the credential is for another call",
                REFUSED_CALL_FULL => "the call is full",
                _ => "the media server is stopping",
            },
        ),
        Err(RelayRefusal::Unavailable) => refusal(E_OTHER, "the media server cannot be reached"),
    }
}

/// The frames answering `renewal`: `Ok` with the new certificate's end and the renewed frame, or an `Error` that says
/// why not (task T242).
fn answer_renewal(renewal: &PendingRenewal, outcome: Renewal) -> Result<Vec<u8>, DeviceSessionError> {
    use crewcraft_proto::renewal::{Renewed, encode_renewed};
    use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
    let frame = |payload: Result<Vec<u8>, crewcraft_proto::message::CodecError>| -> Result<Vec<u8>, DeviceSessionError> {
        frame::encode(&payload.map_err(|_| DeviceSessionError::InvalidRenewalReply)?).map_err(|_| DeviceSessionError::InvalidRenewalReply)
    };
    let refusal = |detail: &str| frame(encode_response(renewal.id, &Response::Error { code: E_NOT_ALLOWED, detail: detail.to_owned() }));
    match outcome {
        Renewal::Issued { certificate, issuer_certificate, not_after } => {
            let mut out = frame(encode_response(renewal.id, &Response::Ok { cursor: not_after }))?;
            out.extend(frame(encode_renewed(renewal.id, &Renewed { certificate, issuer_certificate }))?);
            Ok(out)
        }
        Renewal::TooSoon => refusal("this device's certificate is less than a day old"),
        Renewal::Refused => refusal("no certificate was issued for that request"),
    }
}

/// The frames answering `app`: `Ok`, and the offer frame when there is a newer version (task T413a); or the bytes asked for,
/// as for a file (task T598).
fn answer_app<A: DeviceAuth>(app: &PendingApp, auth: &A, user: &str, rooms: &Mutex<DurableServer>) -> Result<Vec<u8>, DeviceSessionError> {
    let frame = |payload: Result<Vec<u8>, crewcraft_proto::message::CodecError>| -> Result<Vec<u8>, DeviceSessionError> {
        frame::encode(&payload.map_err(|_| DeviceSessionError::InvalidAppReply)?).map_err(|_| DeviceSessionError::InvalidAppReply)
    };
    match &app.ask {
        AppAsk::Newer { platform, version } => {
            let offer = auth.app_offer(platform, version);
            let mut out = frame(encode_response(app.id, &Response::Ok { cursor: u64::from(offer.is_some()) }))?;
            if let Some(offer) = &offer {
                out.extend(frame(crewcraft_proto::app_update::encode_offer(app.id, offer))?);
            }
            Ok(out)
        }
        AppAsk::Part(part) => {
            let Some(bytes) = auth.app_part(part) else {
                let detail = "the server does not have this version of the app".to_owned();
                return frame(encode_response(app.id, &Response::Error { code: crewcraft_server_core::dispatch::E_NO_SUCH_FILE, detail }));
            };
            let mut out = frame(encode_response(app.id, &Response::Ok { cursor: bytes.len() as u64 }))?;
            out.extend(frame(crewcraft_proto::request::encode_bytes(app.id, &bytes))?);
            Ok(out)
        }
        AppAsk::Look { have } => {
            let groups = rooms.lock().map_err(|_| DeviceSessionError::RoomsUnavailable)?.groups_of(user);
            let look = auth.server_look(&groups).encode().map_err(|_| DeviceSessionError::InvalidAppReply)?;
            let hash = Sha256::digest(&look).into();
            let news = (hash != *have).then_some((&hash, look.as_slice()));
            let mut out = frame(encode_response(app.id, &Response::Ok { cursor: 0 }))?;
            out.extend(frame(Ok(crewcraft_proto::server_look::encode_answer(app.id, news)))?);
            Ok(out)
        }
    }
}

/// The frames answering request `id`: that it was done, and then `payload`.
fn answer_with(id: u32, payload: Result<Vec<u8>, crewcraft_proto::message::CodecError>) -> Option<Vec<u8>> {
    let mut out = frame::encode(&encode_response(id, &Response::Ok { cursor: 0 }).ok()?).ok()?;
    out.extend(frame::encode(&payload.ok()?).ok()?);
    Some(out)
}

/// The frames answering `Feedback` request `id` (task T506).
fn answer_feedback(id: u32, answer: &crewcraft_proto::feedback::Answer) -> Result<Vec<u8>, DeviceSessionError> {
    let frame = |payload: Result<Vec<u8>, crewcraft_proto::message::CodecError>| -> Result<Vec<u8>, DeviceSessionError> {
        frame::encode(&payload.map_err(|_| DeviceSessionError::InvalidFeedbackReply)?).map_err(|_| DeviceSessionError::InvalidFeedbackReply)
    };
    let mut out = frame(encode_response(id, &Response::Ok { cursor: 0 }))?;
    out.extend(frame(crewcraft_proto::feedback::encode_answer(id, answer))?);
    Ok(out)
}

/// The frames answering `devices` (task T469).
fn answer_devices(devices: PendingDevices, answer: &DevicesAnswer) -> Result<Vec<u8>, DeviceSessionError> {
    use crewcraft_server_core::dispatch::{E_NO_SUCH_DEVICE, E_NOT_ALLOWED};
    let frame = |payload: Result<Vec<u8>, crewcraft_proto::message::CodecError>| -> Result<Vec<u8>, DeviceSessionError> {
        frame::encode(&payload.map_err(|_| DeviceSessionError::InvalidDevicesReply)?).map_err(|_| DeviceSessionError::InvalidDevicesReply)
    };
    let refusal = |code: u16, detail: &str| Response::Error { code, detail: detail.to_owned() };
    let response = match answer {
        DevicesAnswer::Listed(listed) => Response::Ok { cursor: listed.len() as u64 },
        DevicesAnswer::Ended(count) => Response::Ok { cursor: *count },
        DevicesAnswer::NoSuchDevice => refusal(E_NO_SUCH_DEVICE, "you have no such device"),
        DevicesAnswer::ThisDevice => refusal(E_NOT_ALLOWED, "this is the device you are using: sign out on it instead"),
        DevicesAnswer::Invited(_) => Response::Ok { cursor: 0 },
        DevicesAnswer::Refused(code) => refusal(*code, "that was not done"),
    };
    let mut out = frame(encode_response(devices.id, &response))?;
    match answer {
        DevicesAnswer::Listed(listed) => out.extend(frame(encode_devices(devices.id, listed))?),
        DevicesAnswer::Invited(invitation) => {
            let invited = crewcraft_proto::administration::AdminAnswer::Invitation(invitation.clone());
            out.extend(frame(crewcraft_proto::administration::encode_administration(devices.id, &invited))?);
        }
        _ => {}
    }
    Ok(out)
}

/// Require one sign-in before reading any chat frame. A live account guard covers each subsequent room operation,
/// with locks acquired account first, then rooms. All stream I/O runs outside those guards.
///
/// `reset_deadline` starts a bounded interval for the next complete frame read or reply write. The transport enforces
/// that deadline across its reads and writes. `now_ms` supplies Unix time in milliseconds after inbound frames arrive.
pub fn serve<S: Read + Write, A: DeviceAuth>(
    stream: &mut S,
    auth: &A,
    rooms: &Mutex<DurableServer>,
    server_side: ServerSide,
    reset_deadline: impl FnMut(&mut S) -> io::Result<()>,
    now_ms: impl FnMut() -> u64,
) -> Result<(), DeviceSessionError> {
    serve_with_media(stream, auth, rooms, None, server_side, reset_deadline, now_ms)
}

/// As `serve`, relaying participants' WebRTC offers through `relay` (task T360b6). An offer is checked under the room
/// lock (only someone in the call), then relayed with no lock held, and its answer written in request order.
pub fn serve_with_media<S: Read + Write, A: DeviceAuth>(
    stream: &mut S,
    auth: &A,
    rooms: &Mutex<DurableServer>,
    relay: Option<&dyn MediaRelay>,
    server_side: ServerSide,
    mut reset_deadline: impl FnMut(&mut S) -> io::Result<()>,
    mut now_ms: impl FnMut() -> u64,
) -> Result<(), DeviceSessionError> {
    if let Some(service) = auth.service().map(str::to_owned) {
        return serve_service(stream, auth, rooms, &service, server_side, reset_deadline, now_ms);
    }
    reset_deadline(stream)?;
    let (user, handle) = {
        let signed_in = {
            let Some(first) = frame::read_frame(stream, MAX_SIGN_IN_FRAME)? else {
                return Ok(());
            };
            match signin::decode_opening(first.payload()).map_err(|_| DeviceSessionError::InvalidSignIn)? {
                Opening::SignIn(credentials) => auth.sign_in(credentials, now_ms()).map_err(DeviceSessionError::Auth)?,
                Opening::Resume { token } => auth.resume(token, now_ms()).map_err(DeviceSessionError::Auth)?,
                // External sign-in (tasks T611a, T611e). Beginning is its own short exchange: the app then leaves for the
                // browser and finishes on a new connection. A server without an identity provider refuses both, exactly
                // like a failed sign-in, so the reply reveals nothing.
                Opening::BeginExternal => {
                    let start = auth.begin_external(now_ms()).map_err(DeviceSessionError::Auth)?;
                    let reply = match &start {
                        Some(s) => signin::Reply::ExternalStart {
                            issuer: &s.issuer,
                            client_id: &s.client_id,
                            authorization_endpoint: &s.authorization_endpoint,
                            nonce: &s.nonce,
                        },
                        None => signin::Reply::Refused,
                    };
                    let payload = signin::encode_reply(&reply).map_err(|_| DeviceSessionError::InvalidSignInReply)?;
                    let frame = frame::encode(&payload).map_err(|_| DeviceSessionError::InvalidSignInReply)?;
                    reset_deadline(stream)?;
                    stream.write_all(&frame)?;
                    stream.flush()?;
                    return Ok(());
                }
                Opening::FinishExternal { code, verifier, redirect_uri } => {
                    auth.finish_external(code, verifier, redirect_uri, now_ms()).map_err(DeviceSessionError::Auth)?
                }
                Opening::End { token } => {
                    auth.end(token, now_ms()).map_err(DeviceSessionError::Auth)?;
                    let payload = signin::encode_reply(&signin::Reply::Ended).map_err(|_| DeviceSessionError::InvalidSignInReply)?;
                    let reply = frame::encode(&payload).map_err(|_| DeviceSessionError::InvalidSignInReply)?;
                    reset_deadline(stream)?;
                    stream.write_all(&reply)?;
                    stream.flush()?;
                    return Ok(());
                }
            }
        };

        let reply = match &signed_in {
            Some(session) => signin::Reply::Accepted { token: &session.token },
            None => signin::Reply::Refused,
        };
        let payload = signin::encode_reply(&reply).map_err(|_| DeviceSessionError::InvalidSignInReply)?;
        let reply = frame::encode(&payload).map_err(|_| DeviceSessionError::InvalidSignInReply)?;
        reset_deadline(stream)?;
        stream.write_all(&reply)?;
        stream.flush()?;

        let Some(CommittedSignIn { user, session, .. }) = signed_in else {
            return Ok(());
        };
        (user, session)
    };
    let mut session = Session::new(&user, server_side)
        .with_device(auth.device())
        .with_feedback(auth.takes_feedback())
        .with_link_previews(auth.looks_at_links())
        .with_administrator(auth.administers());
    loop {
        reset_deadline(stream)?;
        let Some(request) = frame::read_frame(stream, MAX_FRAME)? else {
            return Ok(());
        };
        let received_at = now_ms();
        let (mut moderated, mut looked) = (Vec::new(), Vec::new());
        let live = auth
            .with_live_people(&handle, received_at, |people| {
                let mut rooms = rooms.lock().map_err(|_| DeviceSessionError::RoomsUnavailable)?;
                let output = session.receive_durable_with(&mut rooms, people, request.as_bytes(), received_at).map_err(DeviceSessionError::Chat);
                (moderated, looked) = (rooms.take_moderated(), rooms.take_looked());
                output
            })
            .map_err(DeviceSessionError::Auth);
        // Written with no lock held and before the answer: whoever hears that it is deleted finds it in the audit log.
        for deleted in &moderated {
            auth.moderated(deleted, received_at);
        }
        // A moderator is sent nothing that the log does not say they read.
        if !looked.iter().all(|looked| auth.looked(looked, received_at)) {
            return Err(DeviceSessionError::AuditUnavailable);
        }
        let Some(output) = live? else {
            // Withdrawn access also means out of every call now, so the media server drops this person at once (task
            // T360b4). A storage failure here is reported by the next request that needs the store.
            if auth.revoked()
                && let Ok(mut rooms) = rooms.lock()
            {
                let _ = rooms.drop_from_calls(&user, received_at);
            }
            return Err(DeviceSessionError::SessionEnded);
        };
        let output = output?;
        if !output.is_empty() {
            reset_deadline(stream)?;
            stream.write_all(&output)?;
            stream.flush()?;
        }
        if let Some(offer) = session.take_offer() {
            let answer = answer_offer(relay, &offer)?;
            reset_deadline(stream)?;
            stream.write_all(&answer)?;
            stream.flush()?;
        }
        // A certificate request is answered with no room lock held (task T242): issuing signs, and recording it
        // writes the account journal.
        if let Some(renewal) = session.take_renewal() {
            let Some(outcome) = auth.renew(&handle, &renewal.csr, now_ms()).map_err(DeviceSessionError::Auth)? else {
                return Err(DeviceSessionError::SessionEnded);
            };
            let answer = answer_renewal(&renewal, outcome)?;
            reset_deadline(stream)?;
            stream.write_all(&answer)?;
            stream.flush()?;
        }
        // So are the questions for a newer app (tasks T413a, T598): their answers are read from files.
        if let Some(app) = session.take_app() {
            let answer = answer_app(&app, auth, &user, rooms)?;
            reset_deadline(stream)?;
            stream.write_all(&answer)?;
            stream.flush()?;
        }
        // And the person's own devices (task T469), which are in the accounts.
        if let Some(devices) = session.take_devices() {
            let Some(answer) = auth.own_devices(&handle, devices.ask, now_ms()).map_err(DeviceSessionError::Auth)? else {
                return Err(DeviceSessionError::SessionEnded);
            };
            let answer = answer_devices(devices, &answer)?;
            reset_deadline(stream)?;
            stream.write_all(&answer)?;
            stream.flush()?;
        }
        // And what an administrator asks (task T572), which is in the accounts too.
        if let Some(asked) = session.take_administer() {
            let Some(done) = auth.administer(&handle, &asked.act, rooms, now_ms()).map_err(DeviceSessionError::Auth)? else {
                return Err(DeviceSessionError::SessionEnded);
            };
            let answer = administration::frames(asked.id, &done).map_err(|_| DeviceSessionError::InvalidAdministrationReply)?;
            reset_deadline(stream)?;
            stream.write_all(&answer)?;
            stream.flush()?;
        }
        // And what is behind links (task T579), as far as it is known: nothing is waited for here.
        if let Some(asked) = session.take_links() {
            let rows = auth.behind_links(&user, &asked.addresses, now_ms());
            let answer = answer_with(asked.id, crewcraft_proto::link_previews::encode_looked(asked.id, &rows))
                .ok_or(DeviceSessionError::InvalidLinkPreviews)?;
            reset_deadline(stream)?;
            stream.write_all(&answer)?;
            stream.flush()?;
        }
        // And what they say about the app (task T506), which another service has to answer first.
        if let Some(asked) = session.take_feedback() {
            let answer = answer_feedback(asked.id, &auth.pass_on(&user, &asked.feedback, now_ms()))?;
            reset_deadline(stream)?;
            stream.write_all(&answer)?;
            stream.flush()?;
        }
        if session.phase() == Phase::Closed {
            return Ok(());
        }
    }
}

/// Serve the device of the service account `service` (task T620e). Nothing is read as a sign-in: a sign-in frame is not
/// a `Hello`, so it closes the connection unanswered. Locks are taken account first, then rooms, as for a person.
fn serve_service<S: Read + Write, A: DeviceAuth>(
    stream: &mut S,
    auth: &A,
    rooms: &Mutex<DurableServer>,
    service: &str,
    server_side: ServerSide,
    mut reset_deadline: impl FnMut(&mut S) -> io::Result<()>,
    mut now_ms: impl FnMut() -> u64,
) -> Result<(), DeviceSessionError> {
    let mut session = Session::new(service, server_side).with_device(auth.device()).for_service();
    loop {
        reset_deadline(stream)?;
        let Some(request) = frame::read_frame(stream, MAX_FRAME)? else {
            return Ok(());
        };
        let received_at = now_ms();
        let mut looked = Vec::new();
        let live = auth
            .with_live_service(received_at, |people| {
                let mut rooms = rooms.lock().map_err(|_| DeviceSessionError::RoomsUnavailable)?;
                let output = session.receive_durable_with(&mut rooms, people, request.as_bytes(), received_at).map_err(DeviceSessionError::Chat);
                looked = rooms.take_looked();
                output
            })
            .map_err(DeviceSessionError::Auth);
        // It is sent nothing of a room it is not in that the log does not say it read (task T554).
        if !looked.iter().all(|looked| auth.looked(looked, received_at)) {
            return Err(DeviceSessionError::AuditUnavailable);
        }
        let Some(output) = live? else {
            return Err(DeviceSessionError::SessionEnded);
        };
        let output = output?;
        for code in session.take_refusals() {
            auth.service_refused(code);
        }
        if !output.is_empty() {
            reset_deadline(stream)?;
            stream.write_all(&output)?;
            stream.flush()?;
        }
        // A certificate request is answered with no room lock held, as a person's is (tasks T242, T620h).
        if let Some(renewal) = session.take_renewal() {
            let Some(outcome) = auth.renew_service(&renewal.csr, now_ms()).map_err(DeviceSessionError::Auth)? else {
                return Err(DeviceSessionError::SessionEnded);
            };
            let answer = answer_renewal(&renewal, outcome)?;
            reset_deadline(stream)?;
            stream.write_all(&answer)?;
            stream.flush()?;
        }
        if session.phase() == Phase::Closed {
            return Ok(());
        }
    }
}
