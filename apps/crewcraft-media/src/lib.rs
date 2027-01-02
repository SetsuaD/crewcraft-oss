//! The CrewCraft media server (docs/CALLS.md "The shape", tasks T363a and T363c): a selective forwarding unit. It forwards
//! each participant's audio, camera and screen share to the other participants of the same call and to no one else, and does nothing else with it:
//! media is end-to-end encrypted with SFrame on top of WebRTC's own encryption, so the server never decodes it.
//!
//! Owns: admission (a WebRTC offer plus the chat server's media credential, checked with `crewcraft-media-auth`),
//! the participants of each call, and the forwarding between them. WebRTC itself is str0m on CrewCraft's own crypto
//! provider (`crewcraft-media-crypto`).
//!
//! Sans-I/O, like str0m: the caller owns the UDP socket and the clock. It hands received datagrams to
//! [`MediaServer::receive`], calls [`MediaServer::poll`] at the time it returns, and sends the datagrams `poll` gives
//! back. Tests run the whole server in memory.
//!
//! Receiving without renegotiation: a participant's offer has one audio section it sends (its microphone) and some
//! audio sections it only receives. Of the video sections it sends, the first is its camera and the second its screen
//! share; of those it only receives, the last is for a screen share and the others are for cameras ([`Role`]). The server
//! gives each receiving section to one other participant of the call, the earliest joiner first, so forwarding a new
//! participant never needs a new offer. A camera or screen share has a section only while something comes from it
//! ([`QUIET`]): everybody offers both, and few use them. Who is in which section is not announced yet; the SFrame key that opens a frame
//! says who sent it.
//!
//! Keyframes: video starts at a keyframe, and the server cannot see which frames are one. So it asks the sender for one
//! when somebody is given a section and connected, and when they ask for one themselves; at most every [`KEYFRAME_GAP`],
//! so that nobody can make another person's camera send nothing else.
//!
//! Around this core (T363b): [`config`] reads `media.toml` and the chat server's key, [`serve`] drives the core from a
//! UDP socket until told to stop ([`streams`] adds TCP connections, T363d), and [`intake`] is the seam requests come in through (joins, drops, ended calls). The
//! binary, `apps/crewcraft-media-server` (T360b3), adds the chat server's control connection (mutual TLS), which feeds
//! [`intake`]; it lives apart so this crate, the media path, stays pure Rust.

pub mod config;
pub mod intake;
pub mod serve;
mod share;
pub mod streams;

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewcraft_media_auth::Verifier;
use crewcraft_media_pace::{Flow, MARK, Pace, Report, is_again, is_picture};
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{KeyframeRequestKind, MediaAdded, MediaData, MediaKind, Mid};
use str0m::net::{Protocol, Receive, TcpType, Transmit};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};

use share::{Needs, share};
use str0m::bwe::Bitrate;

pub use crewcraft_media_auth::Error as CredentialError;

/// The most participants one call holds.
pub const MAX_CALL_SIZE: usize = 64;
/// The most media sections (sending and receiving) one participant's offer may have.
pub const MAX_MEDIA: usize = 64;
/// The longest offer accepted, in bytes.
pub const MAX_OFFER_BYTES: usize = 64 * 1024;
/// How long `poll` lets the caller wait when no participant asks for an earlier wake-up.
const IDLE: Duration = Duration::from_millis(100);
/// The least time between two keyframes asked of one camera or screen share.
const KEYFRAME_GAP: Duration = Duration::from_millis(500);
/// A camera or screen share nothing came from for so long is off, and gives its sections to others.
const QUIET: Duration = Duration::from_secs(3);
/// Rounds of drain-and-forward in one `poll`; anything left over goes out on the next.
const MAX_ROUNDS: usize = 8;
/// Outputs taken from one participant in one round; the rest wait for the next round.
const MAX_OUTPUTS: usize = 4096;
/// How fast the packets of pictures leave for each participant, in bytes a second: above what eight cameras and a screen
/// need together.
const PACE: u32 = 2_000_000;
/// How often a session says what became of what was sent.
const REPORTS: Duration = Duration::from_secs(1);
/// Somebody for whom more waits than leaves in this time gets nothing more of the pictures until it has left. A page of
/// small writing alone takes a while on a slow connection.
const BEHIND: Duration = Duration::from_secs(3);
/// Frames of at most so many bytes go to somebody without room for the picture too. No picture is so small: it is the word
/// that it is over.
const WORD: usize = 64;
/// When so little waits, they get the pictures again.
const CAUGHT_UP: Duration = Duration::from_millis(300);

/// The media server's own settings.
#[derive(Debug, Clone)]
pub struct Config {
    /// The server name credentials must name (`Grant::media_server`).
    pub server_name: String,
    /// The chat server's media key: only credentials it signed are accepted.
    pub trusted_key: [u8; 32],
    /// The UDP address participants reach the server at; it is the server's ICE candidate.
    pub address: SocketAddr,
}

/// One admitted WebRTC session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ParticipantId(u64);

/// A datagram for the caller to send from the server's socket, or through a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datagram {
    pub to: SocketAddr,
    /// Whether it goes through the TCP connection from there.
    pub stream: bool,
    pub bytes: Vec<u8>,
}

/// An admission: the participant and the SDP answer to give back.
#[derive(Debug, Clone)]
pub struct Joined {
    pub id: ParticipantId,
    pub answer: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinError {
    /// Not a usable offer: too big, too many media sections, unreadable or not acceptable. The credential is not
    /// used up.
    Offer,
    /// The credential was refused (forged, changed, expired, for another media server, or already used).
    Credential(CredentialError),
    /// A good credential, but for another call than the one asked for. It is used up.
    WrongCall,
    /// The call already has as many participants as the server allows (at most `MAX_CALL_SIZE`). The credential is
    /// used up.
    CallFull,
    /// The server is not running (an intake answer when the serving loop has stopped).
    Stopped,
}

/// What a media section is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Microphone,
    Camera,
    Screen,
}

/// A media section a participant sends on.
#[derive(Debug)]
struct Source {
    mid: Mid,
    kind: MediaKind,
    /// For video: when something last came from it, while it is not [`QUIET`].
    last: Option<Instant>,
    /// When it was last asked for a keyframe.
    asked: Option<Instant>,
}

/// A media section the server sends on: it carries one other participant's section, or nothing yet.
#[derive(Debug)]
struct Slot {
    mid: Mid,
    kind: MediaKind,
    source: Option<(ParticipantId, Mid)>,
    /// Whether whoever receives it needs a keyframe.
    needs_keyframe: bool,
    /// Their connection has no room for it.
    waits: bool,
}

struct Participant {
    call: u64,
    person: String,
    device: u64,
    rtc: Rtc,
    /// Media sections the participant sends on.
    inputs: Vec<Source>,
    /// Media sections the participant only receives on.
    slots: Vec<Slot>,
    /// The packets of pictures that are still to be sent to them.
    pace: Pace<Datagram>,
    /// What the way to them carries.
    flow: Flow,
    /// There is news of it.
    reported: bool,
    /// Too much waits: see [`BEHIND`].
    behind: bool,
    /// Packets of pictures they do not get any more were left out here. They have their numbers, so they count as lost as
    /// soon as the next picture comes.
    left_out: bool,
    /// False once its connection is gone (ICE disconnected, closed by the peer, or failed).
    alive: bool,
}

impl Participant {
    fn add_media(&mut self, added: &MediaAdded) {
        if self.inputs.len() + self.slots.len() >= MAX_MEDIA {
            return;
        }
        if added.direction.is_receiving() {
            self.inputs.push(Source { mid: added.mid, kind: added.kind, last: None, asked: None });
        } else if added.direction.is_sending() {
            self.slots.push(Slot { mid: added.mid, kind: added.kind, source: None, needs_keyframe: false, waits: false });
        }
    }

    /// The sections something comes from and what each is for. A third video section is for nothing.
    fn sends(&self) -> impl Iterator<Item = (Mid, Role)> {
        let mut video = [Role::Camera, Role::Screen].into_iter();
        self.inputs.iter().filter_map(move |input| {
            let role = if input.kind == MediaKind::Audio { Role::Microphone } else { video.next()? };
            (input.kind == MediaKind::Audio || input.last.is_some()).then_some((input.mid, role))
        })
    }

    /// The section that carries a new source of this kind, if one is free.
    fn free_slot(&mut self, role: Role) -> Option<&mut Slot> {
        let last_video = self.slots.iter().rposition(|slot| slot.kind == MediaKind::Video);
        let is_for = |at: usize, slot: &Slot| match slot.kind {
            MediaKind::Audio => Role::Microphone,
            MediaKind::Video if Some(at) == last_video => Role::Screen,
            MediaKind::Video => Role::Camera,
        };
        self.slots.iter_mut().enumerate().find(|(at, slot)| slot.source.is_none() && is_for(*at, slot) == role).map(|(_, slot)| slot)
    }

    /// Whether there are pictures for them and no room for any.
    fn no_room(&self) -> bool {
        self.slots.iter().any(|slot| slot.waits)
            && !self.slots.iter().any(|slot| slot.kind == MediaKind::Video && slot.source.is_some() && !slot.waits)
    }

    /// Share what the way to them carries among the pictures they receive, the screen first: `only` if nobody else sees
    /// these. Returns what they can take of each.
    fn share(&mut self, only: bool) -> Vec<((ParticipantId, Mid), u32)> {
        let had_room = !self.no_room();
        let screen = self.slots.iter().rposition(|slot| slot.kind == MediaKind::Video);
        let mut pictures: Vec<(usize, &mut Slot)> =
            self.slots.iter_mut().enumerate().filter(|(_, slot)| slot.kind == MediaKind::Video && slot.source.is_some()).collect();
        pictures.sort_by_key(|(at, _)| Some(*at) != screen);
        let needs: Vec<Needs> = pictures.iter().map(|(at, slot)| Needs::of(Some(*at) == screen, only, slot.waits)).collect();
        let shares = if self.flow.is_wide() { vec![Some(PACE * 8); needs.len()] } else { share(self.flow.bits(), &needs) };
        let mut takes = Vec::new();
        for ((_, slot), share) in pictures.into_iter().zip(shares) {
            slot.waits = share.is_none();
            takes.extend(slot.source.zip(share));
        }
        if had_room && self.no_room() {
            self.pace.clear();
            self.left_out = true;
        }
        takes
    }

    /// Everything the participant's session has to send goes onto `out`, its media onto `media`. Returns when it next
    /// wants to be woken, and whether its media sections changed.
    fn drain(&mut self, id: ParticipantId, now: Instant, out: &mut Vec<Datagram>, media: &mut Vec<(ParticipantId, MediaData)>) -> (Instant, bool) {
        let mut changed = false;
        // The numbers the participant's own offer gives the voice, and pictures that are sent again.
        let voice = self.rtc.codec_config().iter().find(|params| params.spec().codec == Codec::Opus).map(|params| *params.pt());
        let again = self.rtc.codec_config().iter().find(|params| params.spec().codec == Codec::Vp8).and_then(|params| params.resend());
        let again = again.map(|pt| *pt);
        let no_room = self.no_room();
        for input in &mut self.inputs {
            changed |= input.last.take_if(|last| now >= *last + QUIET).is_some();
        }
        let mut report: Option<Report> = None;
        for _ in 0..MAX_OUTPUTS {
            if !self.alive {
                return (now, changed);
            }
            match self.rtc.poll_output() {
                Ok(Output::Timeout(at)) => {
                    if let Some(mut report) = report {
                        if !no_room && report.lost.is_some_and(|lost| lost > 0.0) && std::mem::take(&mut self.left_out) {
                            report.lost = None;
                        }
                        self.flow.report(now, report);
                        self.pace.set_rate(self.flow.pace(now).min(PACE));
                        self.reported = true;
                    }
                    return (self.pace.take(now, out).map_or(at, |next| next.min(at)), changed);
                }
                Ok(Output::Transmit(sent)) => {
                    let datagram = Datagram::of(&sent);
                    if !is_picture(&datagram.bytes, voice) {
                        out.push(datagram);
                    } else if is_again(&datagram.bytes, again) {
                        // Not for a picture they do not get any more.
                        if !no_room {
                            self.pace.push_again(datagram.bytes.len(), datagram);
                        }
                    } else {
                        self.pace.push(datagram.bytes.len(), datagram);
                    }
                }
                Ok(Output::Event(Event::MediaAdded(added))) => {
                    self.add_media(&added);
                    changed = true;
                }
                Ok(Output::Event(Event::MediaData(data))) => {
                    if let Some(input) = self.inputs.iter_mut().find(|input| input.mid == data.mid && input.kind == MediaKind::Video) {
                        changed |= input.last.replace(now).is_none();
                    }
                    media.push((id, data));
                }
                Ok(Output::Event(Event::MediaEgressStats(stats)))
                    if self.slots.iter().any(|slot| slot.mid == stats.mid && slot.kind == MediaKind::Video) =>
                {
                    let report: &mut Report = report.get_or_insert_default();
                    report.sent += stats.bytes;
                    // Without a loss there is no news of this one: how long its last answer took is old.
                    if let Some(lost) = stats.loss {
                        report.answered = report.answered.max(stats.rtt);
                        report.lost = Some(report.lost.map_or(lost, |other| other.max(lost)));
                    }
                }
                Ok(Output::Event(Event::KeyframeRequest(request))) => {
                    self.slots.iter_mut().filter(|slot| slot.mid == request.mid).for_each(|slot| slot.needs_keyframe = true);
                }
                Ok(Output::Event(Event::IceConnectionStateChange(IceConnectionState::Disconnected) | Event::Closed)) => self.alive = false,
                Ok(Output::Event(_)) => {}
                Err(_) => self.alive = false,
            }
        }
        (now, changed)
    }
}

/// The selective forwarding unit: every participant of every call on this server.
pub struct MediaServer {
    config: Config,
    verifier: Verifier,
    crypto: Arc<crewcraft_media_crypto::CryptoProvider>,
    participants: BTreeMap<ParticipantId, Participant>,
    next_id: u64,
    /// Goodbyes (DTLS close_notify) of removed participants, sent on the next `poll`.
    outbox: Vec<Datagram>,
    max_call_size: usize,
    /// Where people without UDP connect to.
    stream_address: Option<SocketAddr>,
    /// The calls in which not everybody may send everything (task T565).
    limits: BTreeMap<u64, Limits>,
    /// The calls that are split into small groups, and who is in which (task T652).
    groups: BTreeMap<u64, BTreeMap<String, u8>>,
}

/// The small group somebody is in, 0 for none.
fn group_of(groups: &BTreeMap<u64, BTreeMap<String, u8>>, participant: &Participant) -> u8 {
    groups.get(&participant.call).and_then(|places| places.get(&participant.person)).copied().unwrap_or(0)
}

/// What only `people` may send in a call; where nothing is set, everybody may send everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Limits {
    pub microphone: bool,
    pub camera: bool,
    pub screen: bool,
    pub people: BTreeSet<String>,
}

impl Limits {
    /// Whether what `person` sends as `role` is passed on.
    fn pass(&self, person: &str, role: Role) -> bool {
        let limited = match role {
            Role::Microphone => self.microphone,
            Role::Camera => self.camera,
            Role::Screen => self.screen,
        };
        !limited || self.people.contains(person)
    }
}

impl Datagram {
    fn of(sent: &Transmit) -> Self {
        Self { to: sent.destination, stream: sent.proto == Protocol::Tcp, bytes: sent.contents.to_vec() }
    }
}

impl MediaServer {
    pub fn new(config: Config) -> Self {
        let verifier = Verifier::new(config.trusted_key, &config.server_name);
        let crypto = Arc::new(crewcraft_media_crypto::provider());
        Self {
            config,
            verifier,
            crypto,
            participants: BTreeMap::new(),
            next_id: 1,
            outbox: Vec::new(),
            max_call_size: MAX_CALL_SIZE,
            stream_address: None,
            limits: BTreeMap::new(),
            groups: BTreeMap::new(),
        }
    }

    /// Allow at most `size` participants per call, between 1 and `MAX_CALL_SIZE` (the default). Calls already larger
    /// keep who they have; only new joins are refused.
    pub fn set_max_call_size(&mut self, size: usize) {
        self.max_call_size = size.clamp(1, MAX_CALL_SIZE);
    }

    /// Name this address to everybody who joins from now on, for a TCP connection where UDP does not get through.
    pub fn set_stream_address(&mut self, address: Option<SocketAddr>) {
        self.stream_address = address;
    }

    /// The address for TCP connections.
    pub fn stream_address(&self) -> Option<SocketAddr> {
        self.stream_address
    }

    /// The address the server gives participants as its ICE candidate.
    pub fn address(&self) -> SocketAddr {
        self.config.address
    }

    /// Admit a participant to `call` with its WebRTC `offer` (SDP) and the chat server's `credential`, at `now` and
    /// wall-clock `now_ms` (milliseconds since the Unix epoch, what credentials expire by).
    ///
    /// The offer is read before the credential is checked, so a bad offer uses nothing up. A credential that checks
    /// out is used up, even if the join is refused for another reason after it. A new session from the same device
    /// in the same call replaces the old one.
    pub fn join(&mut self, call: u64, credential: &[u8], offer: &str, now: Instant, now_ms: u64) -> Result<Joined, JoinError> {
        if offer.len() > MAX_OFFER_BYTES || offer.lines().filter(|line| line.starts_with("m=")).count() > MAX_MEDIA {
            return Err(JoinError::Offer);
        }
        let offer = SdpOffer::from_sdp_string(offer).map_err(|_| JoinError::Offer)?;
        let grant = self.verifier.verify(credential, now_ms).map_err(JoinError::Credential)?;
        if grant.call != call {
            return Err(JoinError::WrongCall);
        }
        let replaced =
            self.participants.iter().find(|(_, p)| p.call == call && p.person == grant.person && p.device == grant.device).map(|(id, _)| *id);
        let others = self.participants.values().filter(|p| p.call == call).count() - usize::from(replaced.is_some());
        if others >= self.max_call_size {
            return Err(JoinError::CallFull);
        }

        // Opus and VP8. ICE lite: the server answers connectivity checks on its one address and starts none.
        let rtc = Rtc::builder().set_crypto_provider(self.crypto.clone()).set_ice_lite(true).set_stats_interval(Some(REPORTS));
        let mut rtc = rtc.clear_codecs().enable_opus(true, false).enable_vp8(true).build(now);
        let candidate = Candidate::host(self.config.address, "udp").map_err(|_| JoinError::Offer)?;
        rtc.add_local_candidate(candidate);
        if let Some(address) = self.stream_address {
            let candidate = Candidate::builder().tcp().host(address).tcptype(TcpType::Passive).build().map_err(|_| JoinError::Offer)?;
            rtc.add_local_candidate(candidate);
        }
        let answer = rtc.sdp_api().accept_offer(offer).map_err(|_| JoinError::Offer)?;

        if let Some(old) = replaced {
            self.remove(old);
        }
        let id = ParticipantId(self.next_id);
        self.next_id += 1;
        let participant = Participant {
            call,
            person: grant.person,
            device: grant.device,
            rtc,
            inputs: Vec::new(),
            slots: Vec::new(),
            pace: Pace::new(PACE),
            flow: Flow::new(PACE * 8),
            reported: false,
            behind: false,
            left_out: false,
            alive: true,
        };
        self.participants.insert(id, participant);
        Ok(Joined { id, answer: answer.to_sdp_string() })
    }

    /// A datagram that arrived on the server's socket from `source`. Returns whether a participant took it.
    pub fn receive(&mut self, now: Instant, source: SocketAddr, bytes: &[u8]) -> bool {
        self.take(now, Protocol::Udp, source, self.config.address, bytes)
    }

    /// The same for one that came through a TCP connection from `source`.
    pub fn receive_stream(&mut self, now: Instant, source: SocketAddr, bytes: &[u8]) -> bool {
        self.stream_address.is_some_and(|address| self.take(now, Protocol::Tcp, source, address, bytes))
    }

    fn take(&mut self, now: Instant, proto: Protocol, source: SocketAddr, destination: SocketAddr, bytes: &[u8]) -> bool {
        let Ok(contents) = bytes.try_into() else {
            return false;
        };
        let input = Input::Receive(now, Receive { proto, source, destination, contents });
        for participant in self.participants.values_mut() {
            if participant.alive && participant.rtc.accepts(&input) {
                if participant.rtc.handle_input(input).is_err() {
                    participant.alive = false;
                }
                return true;
            }
        }
        false
    }

    /// Move time to `now`, forward the media that arrived, and put everything to send onto `out`. Returns when to
    /// call again (sooner if a datagram arrives). Participants whose connection is gone are removed here.
    pub fn poll(&mut self, now: Instant, out: &mut Vec<Datagram>) -> Instant {
        out.append(&mut self.outbox);
        for participant in self.participants.values_mut() {
            if participant.alive && participant.rtc.handle_input(Input::Timeout(now)).is_err() {
                participant.alive = false;
            }
        }
        // When every session is drained and nothing is left to forward, the soonest wake-up any session asked for;
        // otherwise at once.
        let mut settled = None;
        for _ in 0..MAX_ROUNDS {
            let mut media = Vec::new();
            let mut changed = false;
            let mut soonest = now + IDLE;
            for (id, participant) in &mut self.participants {
                let (at, media_changed) = participant.drain(*id, now, out, &mut media);
                soonest = soonest.min(at);
                changed |= media_changed;
            }
            if changed {
                self.assign();
            }
            self.share();
            let asked = self.ask_for_keyframes(now);
            if media.is_empty() && !changed && !asked {
                settled = Some(soonest);
                break;
            }
            for (from, data) in &media {
                self.forward(*from, data);
            }
        }
        let mut next = settled.unwrap_or(now);
        let gone: Vec<ParticipantId> = self.participants.iter().filter(|(_, p)| !p.alive).map(|(id, _)| *id).collect();
        for id in gone {
            self.remove(id);
        }
        if !self.outbox.is_empty() {
            next = now;
        }
        next.max(now)
    }

    /// Remove a participant at once: its tracks stop reaching the others, and it receives nothing more. Its session
    /// is closed (the goodbye goes out on the next `poll`). Returns whether it was here.
    pub fn remove(&mut self, id: ParticipantId) -> bool {
        let Some(mut participant) = self.participants.remove(&id) else {
            return false;
        };
        if participant.alive && participant.rtc.close().is_ok() {
            for _ in 0..MAX_OUTPUTS {
                match participant.rtc.poll_output() {
                    Ok(Output::Transmit(sent)) => self.outbox.push(Datagram::of(&sent)),
                    Ok(Output::Event(_)) => {}
                    Ok(Output::Timeout(_)) | Err(_) => break,
                }
            }
        }
        self.assign();
        true
    }

    /// Drop every session of `person` in `call` (the chat server's word when they leave, are removed or lose
    /// permission). Returns how many were dropped.
    pub fn drop_person(&mut self, call: u64, person: &str) -> usize {
        let ids: Vec<ParticipantId> = self.participants.iter().filter(|(_, p)| p.call == call && p.person == person).map(|(id, _)| *id).collect();
        ids.into_iter().filter(|id| self.remove(*id)).count()
    }

    /// Pass on in `call` only what `limits` allow, from now on and until they are replaced or the call ends. What a
    /// section carries is told by its place in the participant's offer: a changed app that may show a camera can send its
    /// screen as one.
    pub fn limit(&mut self, call: u64, limits: Limits) {
        if limits.microphone || limits.camera || limits.screen {
            self.limits.insert(call, limits);
        } else {
            self.limits.remove(&call);
        }
        self.assign();
    }

    /// Pass on what is sent in `call` only within a small group, from now on and until this is called again or the call ends.
    /// Who is not named is in a group with everybody else who is not; only there do `limit`s count.
    pub fn set_groups(&mut self, call: u64, places: BTreeMap<String, u8>) {
        if places.is_empty() {
            self.groups.remove(&call);
        } else {
            self.groups.insert(call, places);
        }
        self.assign();
    }

    /// Drop everyone in `call` (the call ended). Returns how many were dropped.
    pub fn end_call(&mut self, call: u64) -> usize {
        self.limits.remove(&call);
        self.groups.remove(&call);
        let ids: Vec<ParticipantId> = self.participants.iter().filter(|(_, p)| p.call == call).map(|(id, _)| *id).collect();
        ids.into_iter().filter(|id| self.remove(*id)).count()
    }

    /// Drop everyone on the server (it is shutting down). Their goodbyes go out on the next `poll`. Returns how many
    /// were dropped.
    pub fn close_all(&mut self) -> usize {
        let ids: Vec<ParticipantId> = self.participants.keys().copied().collect();
        ids.into_iter().filter(|id| self.remove(*id)).count()
    }

    /// The participants of `call`, earliest joiner first.
    pub fn participants(&self, call: u64) -> Vec<ParticipantId> {
        self.participants.iter().filter(|(_, p)| p.call == call).map(|(id, _)| *id).collect()
    }

    /// Give every participant's sending sections to the receiving sections of the others in the same group of a call, keeping
    /// what is already given and freeing what belonged to someone gone.
    fn assign(&mut self) {
        let inputs: Vec<(ParticipantId, (u64, u8), Mid, Role)> = self
            .participants
            .iter()
            .filter(|(_, p)| p.alive)
            .flat_map(|(id, p)| {
                let group = group_of(&self.groups, p);
                let limits = self.limits.get(&p.call).filter(|_| group == 0);
                let passed = p.sends().filter(move |(_, role)| limits.is_none_or(|limits| limits.pass(&p.person, *role)));
                passed.map(move |(mid, role)| (*id, (p.call, group), mid, role))
            })
            .collect();
        for (id, participant) in &mut self.participants {
            let place = (participant.call, group_of(&self.groups, participant));
            for slot in &mut participant.slots {
                if let Some((source, mid)) = slot.source
                    && !inputs.iter().any(|(from, at, from_mid, _)| *from == source && *from_mid == mid && *at == place)
                {
                    slot.source = None;
                }
            }
            for (from, at, mid, role) in &inputs {
                if from == id || *at != place || participant.slots.iter().any(|slot| slot.source == Some((*from, *mid))) {
                    continue;
                }
                // On a connection that does not carry everything, whether there is room is found first.
                let waits = !participant.flow.is_wide();
                if let Some(free) = participant.free_slot(*role) {
                    free.source = Some((*from, *mid));
                    free.needs_keyframe = true;
                    free.waits = waits;
                }
            }
        }
    }

    /// Tell whoever sends a picture what those who see it can take, in the calls of which there is news.
    fn share(&mut self) {
        let news: BTreeSet<u64> = self.participants.values_mut().filter_map(|p| std::mem::take(&mut p.reported).then_some(p.call)).collect();
        for call in news {
            let mut people: BTreeMap<u8, usize> = BTreeMap::new();
            for participant in self.participants.values().filter(|p| p.call == call) {
                *people.entry(group_of(&self.groups, participant)).or_default() += 1;
            }
            let mut takes: BTreeMap<(ParticipantId, Mid), u32> = BTreeMap::new();
            for participant in self.participants.values_mut().filter(|p| p.call == call && p.alive) {
                let only = people.get(&group_of(&self.groups, participant)).is_none_or(|people| *people <= 2);
                for (source, bits) in participant.share(only) {
                    takes.entry(source).and_modify(|least| *least = bits.min(*least)).or_insert(bits);
                }
            }
            for ((id, mid), bits) in takes {
                let Some(participant) = self.participants.get_mut(&id) else { continue };
                if let Some(stream) = participant.rtc.direct_api().stream_rx_by_mid(mid, None) {
                    stream.request_remb(Bitrate::bps(u64::from(bits)));
                }
            }
        }
    }

    /// Ask for the keyframes that connected participants need, of who sends them. Returns whether anything was asked.
    fn ask_for_keyframes(&mut self, now: Instant) -> bool {
        let mut wanted: Vec<(ParticipantId, Mid)> = Vec::new();
        for participant in self.participants.values().filter(|p| p.alive && p.rtc.is_connected() && !p.behind) {
            wanted.extend(
                participant
                    .slots
                    .iter()
                    .filter(|slot| slot.needs_keyframe && !slot.waits && slot.kind == MediaKind::Video)
                    .filter_map(|slot| slot.source),
            );
        }
        let mut asked = Vec::new();
        for (id, mid) in wanted {
            let Some(participant) = self.participants.get_mut(&id) else { continue };
            let Some(source) = participant.inputs.iter_mut().find(|source| source.mid == mid) else { continue };
            if asked.contains(&(id, mid)) || source.asked.is_some_and(|last| now < last + KEYFRAME_GAP) {
                continue;
            }
            // Refused only while nothing has come from it, and what comes first is a keyframe.
            if participant.rtc.writer(mid).is_some_and(|mut writer| writer.request_keyframe(None, KeyframeRequestKind::Pli).is_ok()) {
                source.asked = Some(now);
            }
            asked.push((id, mid));
        }
        for participant in self.participants.values_mut().filter(|p| p.alive && p.rtc.is_connected()) {
            for slot in participant.slots.iter_mut().filter(|slot| slot.source.is_some_and(|source| asked.contains(&source))) {
                slot.needs_keyframe = false;
            }
        }
        !asked.is_empty()
    }

    /// Send `data`, which `from` sent, to every other participant of its call that has a section for it. The bytes
    /// are passed on as they came. Of a picture's the server reads the first one: a mark is for whoever does not get the
    /// picture.
    fn forward(&mut self, from: ParticipantId, data: &MediaData) {
        let Some(call) = self.participants.get(&from).map(|p| p.call) else {
            return;
        };
        for (id, participant) in &mut self.participants {
            if *id == from || participant.call != call || !participant.alive {
                continue;
            }
            let waits = participant.pace.behind();
            participant.behind = waits > BEHIND || participant.behind && waits > CAUGHT_UP;
            let Some(slot) = participant.slots.iter_mut().find(|slot| slot.source == Some((from, data.mid))) else {
                continue;
            };
            let marks = data.data.first() == Some(&MARK) && slot.kind == MediaKind::Video;
            let passes = if slot.waits { marks || data.data.len() <= WORD } else { !marks };
            if !passes {
                continue;
            }
            if participant.behind && slot.kind == MediaKind::Video {
                slot.needs_keyframe = true;
                continue;
            }
            let Some(writer) = participant.rtc.writer(slot.mid) else {
                continue;
            };
            let Some(pt) = writer.match_params(data.params) else {
                continue;
            };
            // A refused write (not connected yet, or a payload type it cannot carry) loses this frame for this
            // participant only; the others still get it.
            let _ = writer.write(pt, data.network_time, data.time, data.data.clone());
        }
    }
}
