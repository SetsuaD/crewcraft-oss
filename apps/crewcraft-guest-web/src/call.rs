//! The connection to the media server, and what this person sends: microphone, camera and screen.
//!
//! The sections are those of the apps (docs/CALLS.md): one for this person's voice, camera and screen each, and others that
//! only receive: seven cameras, one screen share, which is the last for pictures, and seven voices. They are all there from
//! the start, so that nothing has to be agreed on again when somebody comes. Which carries whom, the frames say.

use js_sys::Array;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    MediaStream, MediaStreamConstraints, MediaStreamTrack, RtcPeerConnection, RtcPeerConnectionState, RtcRtpCodecCapability, RtcRtpReceiver,
    RtcRtpSender, RtcRtpTransceiver, RtcRtpTransceiverDirection, RtcRtpTransceiverInit, RtcSdpType, RtcSessionDescriptionInit, Worker,
};

use crate::frames::Kind;
use crate::js;
use crate::page::{Act, Acts};
use crate::visit::Event;
use crate::worker::Way;

const CAMERAS: usize = 7;
const VOICES: usize = 7;
/// Bits a second at most, as the apps send.
const CAMERA_BITS: u32 = 500_000;
const SCREEN_BITS: u32 = 2_500_000;

pub struct Connection {
    /// The news of any other connection is old.
    pub number: u32,
    connection: RtcPeerConnection,
    senders: Vec<(Kind, RtcRtpSender)>,
    /// The sections for others' pictures: the cameras, then the screen.
    pictures: Vec<RtcRtpReceiver>,
    voices: Vec<RtcRtpReceiver>,
    _changed: Closure<dyn FnMut()>,
}

fn way(way: Way) -> JsValue {
    serde_json::to_string(&way).unwrap_or_default().into()
}

/// VP8 and what repeats its lost packets: the media server takes nothing else, and an offer of everything is long.
fn only_vp8(section: &RtcRtpTransceiver) {
    let Some(can) = RtcRtpReceiver::get_capabilities("video") else { return };
    let is_wanted = |codec: &JsValue| {
        let name = codec.unchecked_ref::<RtcRtpCodecCapability>().get_mime_type();
        name.eq_ignore_ascii_case("video/VP8") || name.eq_ignore_ascii_case("video/rtx")
    };
    section.set_codec_preferences(&can.get_codecs().iter().filter(is_wanted).collect::<Array>());
}

fn section(connection: &RtcPeerConnection, kind: Kind, sends: bool) -> RtcRtpTransceiver {
    let about = RtcRtpTransceiverInit::new();
    about.set_direction(if sends { RtcRtpTransceiverDirection::Sendonly } else { RtcRtpTransceiverDirection::Recvonly });
    let bits = match kind {
        Kind::Voice => None,
        Kind::Camera => Some(CAMERA_BITS),
        Kind::Screen => Some(SCREEN_BITS),
    };
    if let Some(bits) = bits.filter(|_| sends) {
        about.set_send_encodings(&Array::of1(&js::object(&[("maxBitrate", bits.into())])));
    }
    let made = connection.add_transceiver_with_str_and_init(if kind == Kind::Voice { "audio" } else { "video" }, &about);
    if kind != Kind::Voice {
        only_vp8(&made);
    }
    made
}

impl Connection {
    /// A new connection, whose offer comes as [`Event::Offer`]. `worker` encrypts what goes through it.
    pub fn new(number: u32, worker: &Worker, acts: &Acts) -> Result<Self, JsValue> {
        let connection = RtcPeerConnection::new()?;
        let mut senders = Vec::new();
        for kind in [Kind::Voice, Kind::Camera, Kind::Screen] {
            let sender = section(&connection, kind, true).sender();
            js::pass_through(&sender, worker, &way(Way::Out(kind)))?;
            senders.push((kind, sender));
        }
        let mut pictures = Vec::new();
        for at in 0..=CAMERAS {
            let receiver = section(&connection, if at == CAMERAS { Kind::Screen } else { Kind::Camera }, false).receiver();
            js::pass_through(&receiver, worker, &way(Way::Picture(at as u32)))?;
            pictures.push(receiver);
        }
        let mut voices = Vec::new();
        for at in 0..VOICES {
            let receiver = section(&connection, Kind::Voice, false).receiver();
            js::pass_through(&receiver, worker, &way(Way::Voice(at as u32)))?;
            voices.push(receiver);
        }

        let (of, told) = (connection.clone(), acts.clone());
        let changed = Closure::<dyn FnMut()>::new(move || match of.connection_state() {
            RtcPeerConnectionState::Connected => told.push(Act::Media(number, Event::Connected)),
            RtcPeerConnectionState::Failed | RtcPeerConnectionState::Closed => told.push(Act::Media(number, Event::Lost)),
            _ => {}
        });
        connection.set_onconnectionstatechange(Some(changed.as_ref().unchecked_ref()));
        let (of, told) = (connection.clone(), acts.clone());
        spawn_local(async move {
            let event = match offer(&of).await {
                Ok(offer) => Event::Offer(offer),
                Err(error) => {
                    js::note("there is no offer", &error);
                    Event::Lost
                }
            };
            told.push(Act::Media(number, event));
        });
        Ok(Self { number, connection, senders, pictures, voices, _changed: changed })
    }

    pub fn accept(&self, answer: &str, acts: &Acts) {
        let about = RtcSessionDescriptionInit::new(RtcSdpType::Answer);
        about.set_sdp(answer);
        let (set, number, told) = (self.connection.set_remote_description(&about), self.number, acts.clone());
        spawn_local(async move {
            if let Err(error) = JsFuture::from(set).await {
                js::note("the answer was refused", &error);
                told.push(Act::Media(number, Event::Lost));
            }
        });
    }

    /// Send `track` as `kind` from now on, or nothing.
    pub fn send(&self, kind: Kind, track: Option<&MediaStreamTrack>) {
        for (_, sender) in self.senders.iter().filter(|(of, _)| *of == kind) {
            let done = sender.replace_track(track);
            spawn_local(async move {
                // Refused only by a connection that is closed.
                let _ = JsFuture::from(done).await;
            });
        }
    }

    pub fn picture(&self, section: u32) -> Option<MediaStreamTrack> {
        self.pictures.get(section as usize).map(RtcRtpReceiver::track)
    }

    pub fn voices(&self) -> impl Iterator<Item = MediaStreamTrack> {
        self.voices.iter().map(RtcRtpReceiver::track)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.connection.set_onconnectionstatechange(None);
        self.connection.close();
    }
}

async fn offer(connection: &RtcPeerConnection) -> Result<String, JsValue> {
    let made = JsFuture::from(connection.create_offer()).await?;
    JsFuture::from(connection.set_local_description(made.unchecked_ref())).await?;
    js::get(&made, "sdp").as_string().ok_or(made)
}

/// A track as a stream of its own, which is what an element plays.
pub fn stream_of(track: &MediaStreamTrack) -> Option<MediaStream> {
    MediaStream::new_with_tracks(&Array::of1(track)).ok()
}

/// The microphone, the camera or a screen, once the person lets the page have it. `device` is one they chose.
pub async fn capture(kind: Kind, device: Option<String>) -> Option<MediaStreamTrack> {
    let devices = web_sys::window()?.navigator().media_devices().ok()?;
    let number = |value: f64| JsValue::from(js::object(&[("ideal", value.into())]));
    let exact = device.map(|id| ("deviceId", js::object(&[("exact", id.into())]).into()));
    let got = if kind == Kind::Screen {
        let about = js::object(&[("video", js::object(&[("frameRate", js::object(&[("max", 15.into())]).into())]).into()), ("audio", false.into())]);
        // `getDisplayMedia` takes the same kind of object; the type only names it.
        devices.get_display_media_with_constraints(about.unchecked_ref()).ok()?
    } else {
        let about = MediaStreamConstraints::new();
        if kind == Kind::Voice {
            let on = ["echoCancellation", "noiseSuppression", "autoGainControl"].map(|name| (name, JsValue::TRUE));
            about.set_audio(&js::object(&on.into_iter().chain(exact).collect::<Vec<_>>()));
        } else {
            let size = [("width", number(640.0)), ("height", number(360.0)), ("frameRate", number(20.0))];
            about.set_video(&js::object(&size.into_iter().chain(exact).collect::<Vec<_>>()));
        }
        devices.get_user_media_with_constraints(&about).ok()?
    };
    let stream: MediaStream = JsFuture::from(got).await.ok()?.dyn_into().ok()?;
    let track: MediaStreamTrack = stream.get_tracks().get(0).dyn_into().ok()?;
    if kind == Kind::Screen {
        // Small writing before smooth movement.
        js::set(&track, "contentHint", &"detail".into());
    }
    Some(track)
}
