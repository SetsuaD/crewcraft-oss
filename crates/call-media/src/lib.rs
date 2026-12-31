//! The app's side of a call's sound and pictures (docs/CALLS.md, tasks T449 and T457): one WebRTC session with the media
//! server, which carries this person's voice out and the others' in, and in [`video`] their cameras and screen shares. Each 20 ms frame is coded with Opus (`crewcraft-audio`) and encrypted end
//! to end with SFrame (`crewcraft-sframe`) before WebRTC encrypts it again on its way to the server, so the server
//! forwards what it cannot hear.
//!
//! Owns: the session (str0m on CrewCraft's own crypto provider), the voice encoder, the frame counter of this person's
//! sender key, and in [`incoming`] the others' keys, streams and the mix. Sans-I/O: the caller owns the UDP socket, the
//! audio devices and the clock. Every 20 ms it hands [`CallMedia::talk`] what the microphone took and plays what
//! [`CallMedia::hear`] returns, both through a [`Cleaner`] where the speaker can be heard in the microphone; datagrams go in with [`CallMedia::receive`] and come out of [`CallMedia::poll`].
//!
//! One [`CallMedia`] lasts for the whole call. When the connection is lost, [`CallMedia::offer`] starts another session in
//! the same one: the frame counter goes on, because two frames with one counter under one key would give the key away.

mod clean;
mod incoming;
mod video;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewcraft_audio::{EncoderSettings, FRAME_SAMPLES, SAMPLE_RATE, VoiceEncoder};
use crewcraft_media_pace::{Flow, Pace, Report, is_again, is_picture};
use crewcraft_sframe::{CipherSuite, Key, Sender};
use str0m::bwe::BweKind;
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, Frequency, KeyframeRequestKind, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive, TcpType, Transmit};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use zeroize::Zeroizing;

pub use clean::Cleaner;
use incoming::Incoming;
pub use video::{Picture, Seen};
use video::{Pictures, Watched};

/// Other people one session can receive at the same time.
pub const RECEIVE_SECTIONS: usize = 15;
/// Cameras one session can receive at the same time. There is room for one screen share.
pub const CAMERA_SECTIONS: usize = 8;
/// How fast the packets of pictures leave, in bytes a second: well above what a camera and a screen need together.
const PACE: u32 = 1_250_000;
/// How often the session says what became of what was sent.
const REPORTS: Duration = Duration::from_secs(1);
/// A picture waits while the packets of those before it need longer than this to leave.
const BEHIND: Duration = Duration::from_millis(400);
/// The least a camera gets beside a screen share, in bits a second.
const CAMERA_LEAST: u32 = 60_000;
/// SFrame's cipher suite for call media, the same in every client.
pub const SUITE: CipherSuite = CipherSuite::Aes128GcmSha256;
/// How long [`CallMedia::poll`] lets the caller wait at most.
const IDLE: Duration = Duration::from_millis(100);
/// Outputs taken from the session in one poll; the rest wait for the next.
const MAX_OUTPUTS: usize = 4096;

/// A datagram for the caller to send from its socket, or through its TCP connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datagram {
    pub to: SocketAddr,
    /// Whether it goes through the connection of [`CallMedia::stream_opened`].
    pub stream: bool,
    pub bytes: Vec<u8>,
}

impl Datagram {
    fn of(sent: &Transmit) -> Self {
        Self { to: sent.destination, stream: sent.proto == Protocol::Tcp, bytes: sent.contents.to_vec() }
    }
}

/// Where the session with the media server stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No offer was made yet, or its answer is not here, or the connection is being made.
    Connecting,
    Connected,
    /// The connection is gone, or the server ended it. A new [`CallMedia::offer`] starts another.
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The local address cannot be offered.
    Address,
    /// The media server's answer does not fit the offer, or there is no offer it could answer.
    Answer,
    /// A key that cannot be used.
    Key,
    /// The voice encoder or a frame of the wrong length.
    Audio(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Address => f.write_str("this address cannot be offered for a call"),
            Self::Answer => f.write_str("the media server's answer does not fit the offer"),
            Self::Key => f.write_str("a call key cannot be used"),
            Self::Audio(why) => write!(f, "call audio: {why}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<crewcraft_audio::Error> for Error {
    fn from(error: crewcraft_audio::Error) -> Self {
        Self::Audio(error.to_string())
    }
}

/// What the connection carried of the voices since the last [`CallMedia::take_carried`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Carried {
    /// Frames of the others that were played.
    pub played: u64,
    /// Frames of theirs that were not here in time and could not be made up from the next one.
    pub missing: u64,
    /// What part of this person's own voice did not arrive at the media server, as it says.
    pub sent_lost: Option<f32>,
    /// The longest a packet took to the media server and back.
    pub round_trip: Option<Duration>,
}

/// One session with the media server.
struct Link {
    address: SocketAddr,
    /// This end of the TCP connection, when there is one.
    stream: Option<SocketAddr>,
    /// Where the server takes a TCP connection.
    server_stream: Option<SocketAddr>,
    rtc: Rtc,
    /// The section this person's voice goes out on.
    voice: Mid,
    camera: Mid,
    screen: Mid,
    pending: Option<SdpPendingOffer>,
    /// The packets of pictures that are still to be sent.
    pace: Pace<Datagram>,
    /// What the way to the server carries.
    flow: Flow,
    /// What the server says that the others can take of the camera and of the screen, in bits a second.
    others: [Option<u32>; 2],
    alive: bool,
}

impl Link {
    fn section(&self, picture: Picture) -> Mid {
        match picture {
            Picture::Camera => self.camera,
            Picture::Screen => self.screen,
        }
    }

    /// Send `frame` in section `mid`. One the session does not take is a lost frame.
    fn write(&mut self, mid: Mid, codec: Codec, now: Instant, time: MediaTime, frame: Vec<u8>) {
        let Some(pt) = self.rtc.codec_config().find(|params| params.spec().codec == codec).map(|params| params.pt()) else { return };
        if let Some(writer) = self.rtc.writer(mid) {
            let _ = writer.write(pt, now, time, frame);
        }
    }
}

/// One person's sound and pictures in one call; see the module documentation.
pub struct CallMedia {
    crypto: Arc<crewcraft_media_crypto::CryptoProvider>,
    link: Option<Link>,
    encoder: VoiceEncoder,
    sender: Option<(Sender, Zeroizing<Vec<u8>>)>,
    incoming: Incoming,
    /// 20 ms ticks since the call began, sent or not: the voice's media time.
    ticks: u64,
    pictures: Pictures,
    watched: Watched,
    /// When the first picture was shown: their media time counts from there.
    first_picture: Option<Instant>,
    /// What the media server said of this person's voice since it was last taken: how often, how much was lost each time
    /// together, and the longest round trip.
    voice_reports: (u16, f32, Option<Duration>),
}

impl CallMedia {
    pub fn new() -> Result<Self, Error> {
        let encoder = VoiceEncoder::new(EncoderSettings::default())?;
        Ok(Self {
            crypto: Arc::new(crewcraft_media_crypto::provider()),
            link: None,
            encoder,
            sender: None,
            incoming: Incoming::default(),
            ticks: 0,
            pictures: Pictures::default(),
            watched: Watched::default(),
            first_picture: None,
            voice_reports: (0, 0.0, None),
        })
    }

    /// Start a session from this device's `address` (of the socket datagrams will be sent from), in place of the one there
    /// was: the offer (SDP) for the media server. [`Self::accept`] takes its answer.
    pub fn offer(&mut self, address: SocketAddr, now: Instant) -> Result<String, Error> {
        // Nothing waits here for a packet that is late: `incoming` puts frames in order and decides when one is lost.
        let rtc = Rtc::builder()
            .set_crypto_provider(self.crypto.clone())
            .clear_codecs()
            .enable_opus(true, false)
            .enable_vp8(true)
            .set_stats_interval(Some(REPORTS));
        let mut rtc = rtc.set_reordering_size_audio(0).build(now);
        rtc.add_local_candidate(Candidate::host(address, "udp").map_err(|_| Error::Address)?);
        let mut change = rtc.sdp_api();
        let voice = change.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
        // What each video section is for follows from this order (docs/CALLS.md, T363c).
        let camera = change.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
        let screen = change.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
        for _ in 0..RECEIVE_SECTIONS {
            change.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
        }
        for _ in 0..CAMERA_SECTIONS + 1 {
            change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        }
        let (offer, pending) = change.apply().ok_or(Error::Address)?;
        self.incoming.new_session();
        self.pictures.want(None);
        self.link = Some(Link {
            address,
            stream: None,
            server_stream: None,
            rtc,
            voice,
            camera,
            screen,
            pending: Some(pending),
            pace: Pace::new(PACE),
            flow: Flow::new(PACE * 8),
            others: [None; 2],
            alive: true,
        });
        Ok(offer.to_sdp_string())
    }

    /// The media server's answer to the last offer.
    pub fn accept(&mut self, answer: &str) -> Result<(), Error> {
        let link = self.link.as_mut().ok_or(Error::Answer)?;
        link.server_stream = answer.lines().find_map(stream_address);
        let answer = SdpAnswer::from_sdp_string(answer).map_err(|_| Error::Answer)?;
        let pending = link.pending.take().ok_or(Error::Answer)?;
        link.rtc.sdp_api().accept_answer(pending, answer).map_err(|_| Error::Answer)
    }

    /// Where the media server takes a TCP connection (ICE over TCP, RFC 6544), if its answer says so: for a network that
    /// lets no UDP through (task T363d).
    pub fn server_stream(&self) -> Option<SocketAddr> {
        self.link.as_ref()?.server_stream
    }

    /// There is a TCP connection to [`Self::server_stream`] now, from this device's `address`: the session tries it too.
    pub fn stream_opened(&mut self, address: SocketAddr) -> Result<(), Error> {
        let link = self.link.as_mut().ok_or(Error::Address)?;
        let candidate = Candidate::builder().tcp().host(address).tcptype(TcpType::Active).build().map_err(|_| Error::Address)?;
        link.rtc.add_local_candidate(candidate);
        link.stream = Some(address);
        Ok(())
    }

    pub fn state(&self) -> State {
        match &self.link {
            Some(link) if !link.alive => State::Lost,
            Some(link) if link.rtc.is_connected() => State::Connected,
            _ => State::Connecting,
        }
    }

    /// Send under `key` with key id `kid` from now on. The key already in use changes nothing: its counter goes on. Key ids
    /// only go up, so no key is ever started again from its first counter: a lower one, or another key under the id in
    /// use, is refused.
    pub fn set_sender_key(&mut self, kid: u64, key: &[u8]) -> Result<(), Error> {
        if let Some((sender, base)) = &self.sender
            && sender.key().kid() >= kid
        {
            return if sender.key().kid() == kid && base[..] == *key { Ok(()) } else { Err(Error::Key) };
        }
        self.sender = Some((Sender::new(Key::new(SUITE, kid, key).map_err(|_| Error::Key)?), Zeroizing::new(key.to_vec())));
        self.pictures.set_key(kid, key)
    }

    /// The sender key `person` sends under with key id `kid`.
    pub fn set_key(&mut self, person: &str, kid: u64, key: &[u8]) -> Result<(), Error> {
        self.incoming.set_key(person, kid, key)?;
        self.watched.set_key(person, kid, key)
    }

    /// `person` is no longer in the call: what still arrives under their keys is not played or shown. Under a key they
    /// had, set again, they go on where they were.
    pub fn forget(&mut self, person: &str) {
        self.incoming.forget(person);
        self.watched.forget(person);
    }

    /// A datagram that arrived from `source`. Returns whether it was the session's.
    pub fn receive(&mut self, now: Instant, source: SocketAddr, bytes: &[u8]) -> bool {
        let address = self.link.as_ref().map(|link| link.address);
        self.take(now, Protocol::Udp, source, address, bytes)
    }

    /// The same for one that came through the TCP connection to `source`.
    pub fn receive_stream(&mut self, now: Instant, source: SocketAddr, bytes: &[u8]) -> bool {
        let address = self.link.as_ref().and_then(|link| link.stream);
        self.take(now, Protocol::Tcp, source, address, bytes)
    }

    fn take(&mut self, now: Instant, proto: Protocol, source: SocketAddr, destination: Option<SocketAddr>, bytes: &[u8]) -> bool {
        let Some(link) = self.link.as_mut().filter(|link| link.alive) else { return false };
        let (Some(destination), Ok(contents)) = (destination, bytes.try_into()) else { return false };
        let input = Input::Receive(now, Receive { proto, source, destination, contents });
        if !link.rtc.accepts(&input) {
            return false;
        }
        link.alive = link.rtc.handle_input(input).is_ok();
        true
    }

    /// Move time to `now`, take in what arrived and put what is to be sent onto `out`. Returns when to call again (sooner
    /// if a datagram arrives).
    pub fn poll(&mut self, now: Instant, out: &mut Vec<Datagram>) -> Instant {
        let later = now + IDLE;
        let Some(link) = self.link.as_mut().filter(|link| link.alive) else { return later };
        if link.rtc.handle_input(Input::Timeout(now)).is_err() {
            link.alive = false;
        }
        for mid in self.watched.asks(now) {
            if let Some(mut writer) = link.rtc.writer(mid) {
                let _ = writer.request_keyframe(None, KeyframeRequestKind::Pli);
            }
        }
        let voice = link.rtc.codec_config().iter().find(|params| params.spec().codec == Codec::Opus).map(|params| *params.pt());
        let again = link.rtc.codec_config().iter().find(|params| params.spec().codec == Codec::Vp8).and_then(|params| params.resend());
        let again = again.map(|pt| *pt);
        let mut next = now;
        let mut report = None;
        for _ in 0..MAX_OUTPUTS {
            if !link.alive {
                return later;
            }
            match link.rtc.poll_output() {
                Ok(Output::Timeout(at)) => {
                    next = at.clamp(now, later);
                    break;
                }
                Ok(Output::Transmit(sent)) => {
                    let datagram = Datagram::of(&sent);
                    if !is_picture(&datagram.bytes, voice) {
                        out.push(datagram);
                    } else if is_again(&datagram.bytes, again) {
                        link.pace.push_again(datagram.bytes.len(), datagram);
                    } else {
                        link.pace.push(datagram.bytes.len(), datagram);
                    }
                }
                Ok(Output::Event(Event::MediaData(data))) => {
                    if !self.watched.take(now, data.mid, &data.data) {
                        self.incoming.take(data.mid, &data.data);
                    }
                }
                Ok(Output::Event(Event::KeyframeRequest(request))) => {
                    self.pictures.want(Picture::ALL.into_iter().find(|picture| link.section(*picture) == request.mid));
                }
                Ok(Output::Event(Event::MediaEgressStats(stats))) if stats.mid == link.voice => {
                    if let Some(lost) = stats.loss {
                        let (reports, all, longest) = &mut self.voice_reports;
                        (*reports, *all, *longest) = (reports.saturating_add(1), *all + lost, (*longest).max(stats.rtt));
                    }
                }
                Ok(Output::Event(Event::MediaEgressStats(stats))) => {
                    let report: &mut Report = report.get_or_insert_default();
                    report.sent += stats.bytes;
                    // Without a loss there is no news of this one: how long its last answer took is old.
                    if let Some(lost) = stats.loss {
                        report.answered = report.answered.max(stats.rtt);
                        report.lost = Some(report.lost.map_or(lost, |other| other.max(lost)));
                    }
                }
                Ok(Output::Event(Event::EgressBitrateEstimate(BweKind::Remb { mid, estimate }))) => {
                    let bits = Some(u32::try_from(estimate.as_u64()).unwrap_or(u32::MAX));
                    let [camera, screen] = &mut link.others;
                    if mid == link.camera {
                        *camera = bits;
                    } else if mid == link.screen {
                        *screen = bits;
                    }
                }
                Ok(Output::Event(Event::IceConnectionStateChange(IceConnectionState::Disconnected) | Event::Closed)) | Err(_) => link.alive = false,
                Ok(Output::Event(_)) => {}
            }
        }
        if let Some(report) = report {
            link.flow.report(now, report);
            link.pace.set_rate(link.flow.pace(now).min(PACE));
        }
        link.pace.take(now, out).map_or(next, |at| next.min(at))
    }

    /// The next 20 ms from the microphone (`FRAME_SAMPLES` samples), or `None` while it is muted: nothing is sent then.
    /// Call it every 20 ms either way. Before the session is connected and a sender key is set nothing is sent either.
    pub fn talk(&mut self, now: Instant, voice: Option<&[f32]>) -> Result<(), Error> {
        let ticks = self.ticks;
        self.ticks += 1;
        let (Some(voice), Some((sender, _))) = (voice, self.sender.as_mut()) else { return Ok(()) };
        let Some(link) = self.link.as_mut().filter(|link| link.alive && link.rtc.is_connected()) else { return Ok(()) };
        let packet = self.encoder.encode_f32(voice)?;
        let frame = sender.encrypt(&[], &packet).map_err(|_| Error::Key)?;
        let time = MediaTime::new(ticks.wrapping_mul(FRAME_SAMPLES as u64), Frequency::FORTY_EIGHT_KHZ);
        link.write(link.voice, Codec::Opus, now, time, frame);
        Ok(())
    }

    /// What the connection carried of the voices since this was last asked.
    pub fn take_carried(&mut self) -> Carried {
        let (reports, all, round_trip) = std::mem::take(&mut self.voice_reports);
        let (played, missing) = self.incoming.take_counts();
        Carried { played, missing, sent_lost: (reports > 0).then(|| all / f32::from(reports)), round_trip }
    }

    /// Whether the next frame of this picture has to be a keyframe: nobody can use another.
    pub fn wants_keyframe(&self, picture: Picture) -> bool {
        self.pictures.wanted(picture)
    }

    /// How many bits a second this picture may take: what the connection carries, what those who see it can take, and
    /// beside the other picture its part. 0 while the ones before it are still on their way out: the next one waits.
    pub fn bits(&self, picture: Picture) -> u32 {
        let Some(link) = &self.link else { return PACE * 8 };
        if link.pace.behind() > BEHIND {
            return 0;
        }
        let all = link.flow.bits();
        let camera = if self.pictures.begun(Picture::Screen) { (all / 5).max(CAMERA_LEAST) } else { all };
        let [for_camera, for_screen] = link.others;
        let (carries, take) = match picture {
            Picture::Camera => (camera, for_camera),
            Picture::Screen if self.pictures.begun(Picture::Camera) => (all.saturating_sub(camera.min(all / 5 * 2)), for_screen),
            Picture::Screen => (all, for_screen),
        };
        take.map_or(carries, |take| take.min(carries)).max(1)
    }

    /// Show the others the next VP8 frame of this picture. Whoever shows one sends at least a frame each second, or the
    /// others take it to be over. Nothing is sent before the session is connected and a sender key is set.
    pub fn show(&mut self, now: Instant, picture: Picture, frame: &[u8]) -> Result<(), Error> {
        let Some(link) = self.link.as_mut().filter(|link| link.alive && link.rtc.is_connected()) else {
            self.pictures.want(Some(picture));
            return Ok(());
        };
        let Some(sealed) = self.pictures.seal(picture, frame)? else { return Ok(()) };
        let since = now.saturating_duration_since(*self.first_picture.get_or_insert(now));
        link.write(link.section(picture), Codec::Vp8, now, since.into(), sealed);
        if let Some(mark) = self.pictures.mark(now, picture)? {
            // Each frame has a time of its own in RTP.
            link.write(link.section(picture), Codec::Vp8, now, (since + Duration::from_millis(1)).into(), mark);
        }
        Ok(())
    }

    /// Show this picture no more.
    pub fn hide(&mut self, now: Instant, picture: Picture) -> Result<(), Error> {
        let Some(sealed) = self.pictures.end(picture)? else { return Ok(()) };
        let since = now.saturating_duration_since(*self.first_picture.get_or_insert(now));
        if let Some(link) = self.link.as_mut().filter(|link| link.alive && link.rtc.is_connected()) {
            link.write(link.section(picture), Codec::Vp8, now, since.into(), sealed);
        }
        Ok(())
    }

    /// What there is to see of the others since the last call.
    pub fn watch(&mut self, now: Instant) -> Vec<Seen> {
        self.watched.seen(now)
    }

    /// The decoder could not use a frame of `person`'s picture: it goes on with the next keyframe, which is asked for.
    pub fn broken(&mut self, person: &str, picture: Picture) {
        self.watched.broken(person, picture);
    }

    /// The next 20 ms to play: everybody heard now, mixed. Call it every 20 ms.
    pub fn hear(&mut self) -> Vec<f32> {
        self.incoming.play()
    }

    /// Who is speaking now, by name.
    pub fn speaking(&self) -> Vec<String> {
        self.incoming.speaking()
    }

    /// End the session: the server learns at once, with the datagrams put onto `out`.
    pub fn close(&mut self, out: &mut Vec<Datagram>) {
        let Some(mut link) = self.link.take().filter(|link| link.alive) else { return };
        if link.rtc.close().is_err() {
            return;
        }
        for _ in 0..MAX_OUTPUTS {
            match link.rtc.poll_output() {
                Ok(Output::Transmit(sent)) => out.push(Datagram::of(&sent)),
                Ok(Output::Event(_)) => {}
                Ok(Output::Timeout(_)) | Err(_) => return,
            }
        }
    }
}

/// The address of a TCP candidate that waits for connections, if `line` of an SDP is one.
fn stream_address(line: &str) -> Option<SocketAddr> {
    let candidate = Candidate::from_sdp_string(line.strip_prefix("a=")?).ok()?;
    (candidate.proto() == Protocol::Tcp && candidate.tcptype() == Some(TcpType::Passive)).then(|| candidate.addr())
}

const _: () = assert!(SAMPLE_RATE == 48_000);
