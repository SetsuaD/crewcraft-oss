//! The app's side of a call's sound (docs/CALLS.md, task T449): one WebRTC session with the media server, which carries
//! this person's voice out and the others' in. Each 20 ms frame is coded with Opus (`crewcraft-audio`) and encrypted end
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

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewcraft_audio::{EncoderSettings, FRAME_SAMPLES, SAMPLE_RATE, VoiceEncoder};
use crewcraft_sframe::{CipherSuite, Key, Sender};
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, Frequency, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use zeroize::Zeroizing;

pub use clean::Cleaner;
use incoming::Incoming;

/// Other people one session can receive at the same time.
pub const RECEIVE_SECTIONS: usize = 15;
/// SFrame's cipher suite for call media, the same in every client.
pub const SUITE: CipherSuite = CipherSuite::Aes128GcmSha256;
/// How long [`CallMedia::poll`] lets the caller wait at most.
const IDLE: Duration = Duration::from_millis(100);
/// Outputs taken from the session in one poll; the rest wait for the next.
const MAX_OUTPUTS: usize = 4096;

/// A datagram for the caller to send from its socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datagram {
    pub to: SocketAddr,
    pub bytes: Vec<u8>,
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

/// One session with the media server.
struct Link {
    address: SocketAddr,
    rtc: Rtc,
    /// The section this person's voice goes out on.
    voice: Mid,
    pending: Option<SdpPendingOffer>,
    alive: bool,
}

/// One person's sound in one call; see the module documentation.
pub struct CallMedia {
    crypto: Arc<crewcraft_media_crypto::CryptoProvider>,
    link: Option<Link>,
    encoder: VoiceEncoder,
    sender: Option<(Sender, Zeroizing<Vec<u8>>)>,
    incoming: Incoming,
    /// 20 ms ticks since the call began, sent or not: the voice's media time.
    ticks: u64,
}

impl CallMedia {
    pub fn new() -> Result<Self, Error> {
        let encoder = VoiceEncoder::new(EncoderSettings::default())?;
        Ok(Self { crypto: Arc::new(crewcraft_media_crypto::provider()), link: None, encoder, sender: None, incoming: Incoming::default(), ticks: 0 })
    }

    /// Start a session from this device's `address` (of the socket datagrams will be sent from), in place of the one there
    /// was: the offer (SDP) for the media server. [`Self::accept`] takes its answer.
    pub fn offer(&mut self, address: SocketAddr, now: Instant) -> Result<String, Error> {
        // Nothing waits here for a packet that is late: `incoming` puts frames in order and decides when one is lost.
        let mut rtc =
            Rtc::builder().set_crypto_provider(self.crypto.clone()).clear_codecs().enable_opus(true, false).set_reordering_size_audio(0).build(now);
        rtc.add_local_candidate(Candidate::host(address, "udp").map_err(|_| Error::Address)?);
        let mut change = rtc.sdp_api();
        let voice = change.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
        for _ in 0..RECEIVE_SECTIONS {
            change.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
        }
        let (offer, pending) = change.apply().ok_or(Error::Address)?;
        self.incoming.new_session();
        self.link = Some(Link { address, rtc, voice, pending: Some(pending), alive: true });
        Ok(offer.to_sdp_string())
    }

    /// The media server's answer to the last offer.
    pub fn accept(&mut self, answer: &str) -> Result<(), Error> {
        let link = self.link.as_mut().ok_or(Error::Answer)?;
        let answer = SdpAnswer::from_sdp_string(answer).map_err(|_| Error::Answer)?;
        let pending = link.pending.take().ok_or(Error::Answer)?;
        link.rtc.sdp_api().accept_answer(pending, answer).map_err(|_| Error::Answer)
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
        Ok(())
    }

    /// The sender key `person` sends under with key id `kid`.
    pub fn set_key(&mut self, person: &str, kid: u64, key: &[u8]) -> Result<(), Error> {
        self.incoming.set_key(person, kid, key)
    }

    /// `person` is no longer in the call: what still arrives under their keys is not played. Under a key they had, set
    /// again, they go on where they were.
    pub fn forget(&mut self, person: &str) {
        self.incoming.forget(person);
    }

    /// A datagram that arrived from `source`. Returns whether it was the session's.
    pub fn receive(&mut self, now: Instant, source: SocketAddr, bytes: &[u8]) -> bool {
        let Some(link) = self.link.as_mut().filter(|link| link.alive) else { return false };
        let Ok(contents) = bytes.try_into() else { return false };
        let input = Input::Receive(now, Receive { proto: Protocol::Udp, source, destination: link.address, contents });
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
        for _ in 0..MAX_OUTPUTS {
            if !link.alive {
                return later;
            }
            match link.rtc.poll_output() {
                Ok(Output::Timeout(at)) => return at.clamp(now, later),
                Ok(Output::Transmit(sent)) => out.push(Datagram { to: sent.destination, bytes: sent.contents.to_vec() }),
                Ok(Output::Event(Event::MediaData(data))) => self.incoming.take(data.mid, &data.data),
                Ok(Output::Event(Event::IceConnectionStateChange(IceConnectionState::Disconnected) | Event::Closed)) | Err(_) => link.alive = false,
                Ok(Output::Event(_)) => {}
            }
        }
        now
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
        let Some(pt) = link.rtc.codec_config().find(|params| params.spec().codec == Codec::Opus).map(|params| params.pt()) else { return Ok(()) };
        let time = MediaTime::new(ticks.wrapping_mul(FRAME_SAMPLES as u64), Frequency::FORTY_EIGHT_KHZ);
        if let Some(writer) = link.rtc.writer(link.voice) {
            // A frame the session does not take is a lost frame: the next one is 20 ms away.
            let _ = writer.write(pt, now, time, frame);
        }
        Ok(())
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
                Ok(Output::Transmit(sent)) => out.push(Datagram { to: sent.destination, bytes: sent.contents.to_vec() }),
                Ok(Output::Event(_)) => {}
                Ok(Output::Timeout(_)) | Err(_) => return,
            }
        }
    }
}

const _: () = assert!(SAMPLE_RATE == 48_000);
