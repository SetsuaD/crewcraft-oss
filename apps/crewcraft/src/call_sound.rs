//! The sound of the call this app is in (docs/CALLS.md, task T451): one thread that owns the call's media session
//! (`crewcraft-call-media`), its UDP socket (and in `call_stream` its TCP connection), and the microphone and speaker. The call's pictures go through the same
//! session (`call_pictures`, task T458).
//!
//! The worker (`worker.rs`) owns the call itself and talks to the chat server. It hands orders in with
//! [`CallSound::order`]; the thread's [`Report`]s come back among the worker's inputs. A session is made in three steps:
//! `Order::Connect` with the media server's address, `Report::Offer` for the worker to send, `Order::Answer`. When the
//! session is lost the thread says so and the worker starts again, in the same thread: the counter of this person's
//! voice must go on (`CallMedia`).
//!
//! Devices are opened beside this thread, because a sound system may take seconds to answer. One that is missing or
//! goes away costs only its half of the call, and is tried again.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crewcraft_call_media::{CallMedia, Cleaner, State};
use crewcraft_proto::call_report::CallReport;
use crewcraft_ui_model::{
    CallPicturesState, CallSoundState, CallStage, DeviceChoice, DeviceTrouble, ScreenChoice, ScreensOffered, SoundDevice, SoundDevices, SoundLink,
};
use zeroize::Zeroizing;

use crate::call_pictures::{CallCamera, CallScreen, Pictures};
use crate::call_report::Stay;
use crate::call_stream::Stream;

/// The length of one frame.
const FRAME: Duration = Duration::from_millis(20);
/// The longest the thread sleeps between two looks at the socket and the devices.
const STEP: Duration = Duration::from_millis(3);
/// How long a new sender key waits before it is used, so that the others have it by then. Whoever it shuts out is no
/// longer served by the media server in the meantime.
const KEY_DELAY: Duration = Duration::from_millis(1_500);
/// How long until a device that did not open, or went away, is tried again.
const DEVICE_RETRY: Duration = Duration::from_secs(3);
/// Datagrams read in one turn, so that a flood cannot keep the thread from the rest.
const MAX_DATAGRAMS: usize = 512;
/// Frames the clock makes up for in one turn, after the thread was held up.
const MAX_BEHIND: u32 = 10;
/// How long dropping a [`CallSound`] waits for the session's goodbye to be sent.
const GOODBYE: Duration = Duration::from_millis(300);

/// An open microphone: 48 kHz mono in frames of 20 ms. Dropping it closes it.
pub trait CallMicrophone: Send {
    /// The next frame, when it is here.
    fn frame(&mut self) -> Option<Vec<f32>>;
    fn lost(&self) -> bool;
}

/// An open speaker. Dropping it closes it.
pub trait CallSpeaker: Send {
    /// Whether it is time for the next frame.
    fn wants(&self) -> bool;
    fn play(&mut self, frame: &[f32]);
    fn lost(&self) -> bool;
}

/// Finds and opens the devices a call uses: the one with this id, or the system's own choice. All of it may take seconds.
pub trait CallDevices: Send + Sync {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble>;
    fn microphone(&self, id: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble>;
    fn speaker(&self, id: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble>;
    fn camera(&self, _id: Option<&str>) -> Result<Box<dyn CallCamera>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }
    /// On a phone, the camera to change to from one that looks `away` from the person, or towards them.
    fn other_camera(&self, _away: bool) -> Option<SoundDevice> {
        None
    }
    /// Whether the app can use a camera on this system, be there one or not.
    fn has_camera(&self) -> bool {
        false
    }
    /// How the person says which screen or window to share. `window`: whether the app has one of its own.
    fn screens(&self, _window: bool) -> Result<ScreensOffered, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }
    /// Open that screen or window. With a dialog of the system's this waits for the person, or until `given_up`; `None`
    /// when they chose nothing.
    fn screen(&self, _choice: &ScreenChoice, _given_up: &dyn Fn() -> bool) -> Result<Option<Box<dyn CallScreen>>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }
    /// Whether the app can share a screen on this system.
    fn has_screens(&self) -> bool {
        false
    }
    /// A call that uses the devices begins (before the first one opens) or is over (after the last one closed).
    fn in_call(&self, _on: bool) {}
    /// A voice message is recorded from now on (before the microphone opens), or no longer (task T567).
    fn recording(&self, _on: bool) {}
    /// Whether the person chooses among them in the app; otherwise the system's own controls do.
    fn chosen_here(&self) -> bool {
        true
    }
}

/// The devices, and which of them the person chose (task T452): the app changes the choice, and a running call follows it.
/// The window sees the pictures of the call on the stage.
pub struct CallDesk {
    devices: Arc<dyn CallDevices>,
    choice: Mutex<DeviceChoice>,
    stage: CallStage,
}

impl CallDesk {
    pub fn new(devices: Arc<dyn CallDevices>, choice: DeviceChoice) -> Self {
        Self { devices, choice: Mutex::new(choice), stage: CallStage::default() }
    }

    pub fn stage(&self) -> CallStage {
        self.stage.clone()
    }

    pub fn devices(&self) -> Arc<dyn CallDevices> {
        self.devices.clone()
    }

    pub fn choice(&self) -> DeviceChoice {
        self.choice.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn choose(&self, choice: DeviceChoice) {
        *self.choice.lock().unwrap_or_else(PoisonError::into_inner) = choice;
    }
}

/// The devices of this computer or phone. On a phone they are used through `phone_sound::PhoneDevices`.
pub fn system_devices() -> Arc<dyn CallDevices> {
    Arc::new(system::System::default())
}

mod system {
    use crewcraft_sound::{Device, Error, Microphone, Sound, Speaker};
    use crewcraft_ui_model::{DeviceTrouble, ScreenChoice, ScreensOffered, SoundDevice, SoundDevices};

    use super::{CallCamera, CallDevices, CallMicrophone, CallScreen, CallSpeaker};
    use crate::call_pictures::SystemCameras;

    pub struct System(Sound, SystemCameras);

    impl Default for System {
        fn default() -> Self {
            Self(Sound::new("CrewCraft"), SystemCameras::default())
        }
    }

    fn trouble(error: Error) -> DeviceTrouble {
        match error {
            Error::NoSoundSystem => DeviceTrouble::NoSoundSystem,
            Error::NoDevice => DeviceTrouble::Missing,
            Error::Denied => DeviceTrouble::Denied,
            Error::Other(why) => DeviceTrouble::Other(why),
        }
    }

    impl CallDevices for System {
        fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
            let named = |devices: Vec<Device>| devices.into_iter().map(|Device { id, name }| SoundDevice { id, name }).collect();
            let found = self.0.devices().map_err(trouble)?;
            Ok(SoundDevices { microphones: named(found.microphones), speakers: named(found.speakers), cameras: self.1.list() })
        }

        fn microphone(&self, id: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
            Ok(Box::new(self.0.microphone(id).map_err(trouble)?))
        }

        fn speaker(&self, id: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
            Ok(Box::new(self.0.speaker(id).map_err(trouble)?))
        }

        fn camera(&self, id: Option<&str>) -> Result<Box<dyn CallCamera>, DeviceTrouble> {
            self.1.open(id)
        }

        fn other_camera(&self, away: bool) -> Option<SoundDevice> {
            self.1.other(away)
        }

        fn has_camera(&self) -> bool {
            true
        }

        fn screens(&self, window: bool) -> Result<ScreensOffered, DeviceTrouble> {
            self.1.screens(window)
        }

        fn screen(&self, choice: &ScreenChoice, given_up: &dyn Fn() -> bool) -> Result<Option<Box<dyn CallScreen>>, DeviceTrouble> {
            self.1.screen(choice, given_up)
        }

        fn has_screens(&self) -> bool {
            true
        }
    }

    impl CallMicrophone for Microphone {
        fn frame(&mut self) -> Option<Vec<f32>> {
            Microphone::frame(self)
        }

        fn lost(&self) -> bool {
            Microphone::lost(self)
        }
    }

    impl CallSpeaker for Speaker {
        fn wants(&self) -> bool {
            Speaker::wants(self)
        }

        fn play(&mut self, frame: &[f32]) {
            Speaker::play(self, frame);
        }

        fn lost(&self) -> bool {
            Speaker::lost(self)
        }
    }
}

/// What the worker tells the thread.
pub enum Order {
    /// Make a session with the media server at this address, in place of the one there was.
    Connect(String),
    /// The media server's answer to the last offer.
    Answer(String),
    /// The keys as they are now: this person's sender key, and those of everybody else in the call.
    Keys {
        kid: u64,
        key: Zeroizing<Vec<u8>>,
        others: OthersKeys,
    },
    Mute(bool),
    /// Turn the camera on or off.
    Camera(bool),
    /// Change to the camera on the other side of the phone.
    OtherCamera,
    /// Share this screen or window, or stop.
    Screen(Option<ScreenChoice>),
}

/// The sender keys of the others in the call, by person and key id.
pub type OthersKeys = BTreeMap<String, BTreeMap<u64, Zeroizing<Vec<u8>>>>;

/// What the thread tells the worker.
#[derive(Debug)]
pub enum Report {
    /// The offer to send to the media server, for `Order::Connect`.
    Offer(String),
    /// There is no session: it could not be made, or it is gone. Another `Order::Connect` makes one.
    Lost,
    /// How the call sounds now, when it changed.
    State(CallSoundState),
    /// Which pictures there are now, when that changed.
    Pictures(CallPicturesState),
}

/// The running thread. Dropping it ends the session and closes the devices.
pub struct CallSound {
    orders: Option<Sender<Order>>,
    thread: Option<JoinHandle<()>>,
    /// How it goes, for the report at the end (task T580).
    stay: Arc<Mutex<Stay>>,
}

impl CallSound {
    /// Start for one call. `report` is called from the thread and must not block.
    pub fn start(desk: Arc<CallDesk>, muted: bool, report: impl Fn(Report) + Send + 'static) -> std::io::Result<Self> {
        let media = CallMedia::new().map_err(std::io::Error::other)?;
        let (orders, queue) = mpsc::channel();
        let now = Instant::now();
        let devices = desk.devices();
        let stay = Arc::new(Mutex::new(Stay::new(now)));
        let run = Run {
            media,
            stay: stay.clone(),
            socket: None,
            stream: None,
            pictures: Pictures::new(desk.clone()),
            told_pictures: CallPicturesState::default(),
            desk,
            microphone: Device::new(now),
            speaker: Device::new(now),
            cleaner: Cleaner::default(),
            microphone_clock: now,
            speaker_clock: now,
            next_key: None,
            kid: 0,
            others: OthersKeys::new(),
            // Until an order asks for a session there is none to lose.
            lost_told: true,
            muted,
            told: None,
            report: Box::new(report),
        };
        let thread = thread::Builder::new().name("crewcraft-call".into()).spawn(move || {
            devices.in_call(true);
            run.run(&queue);
            devices.in_call(false);
        })?;
        Ok(Self { orders: Some(orders), thread: Some(thread), stay })
    }

    /// How the sound of the call was until now, for whoever is out of it (task T580); `left`: by their own doing.
    pub fn how_it_was(&self, left: bool) -> CallReport {
        self.stay.lock().unwrap_or_else(PoisonError::into_inner).report(Instant::now(), left)
    }

    pub fn order(&self, order: Order) {
        if let Some(orders) = &self.orders {
            // The thread ends only when this is dropped.
            let _ = orders.send(order);
        }
    }
}

impl Drop for CallSound {
    fn drop(&mut self) {
        self.orders.take();
        let Some(thread) = self.thread.take() else { return };
        let end = Instant::now() + GOODBYE;
        while !thread.is_finished() && Instant::now() < end {
            thread::sleep(STEP);
        }
    }
}

/// A device, and whether it is the one that was asked for and not the system's in its place.
type Opened<T> = Result<(Box<T>, bool), DeviceTrouble>;

/// A device that is open, being opened, or tried again later.
pub(crate) struct Device<T: ?Sized> {
    /// What the person chose; `None` is the system's.
    chosen: Option<SoundDevice>,
    pub(crate) open: Option<Box<T>>,
    /// Whether `open` is the system's in place of the chosen one, which is then tried again.
    instead: bool,
    /// `open` is new since this was last looked at.
    new: bool,
    opening: Option<Receiver<Opened<T>>>,
    next_try: Instant,
    pub(crate) trouble: Option<DeviceTrouble>,
}

impl<T: ?Sized + Send + 'static> Device<T> {
    pub(crate) fn new(now: Instant) -> Self {
        Self { chosen: None, open: None, instead: false, new: false, opening: None, next_try: now, trouble: None }
    }

    /// Change to `chosen`, take what was opened, let go of what was `lost`, and open one when it is time. In place of a
    /// chosen one that cannot be used the system's is.
    pub(crate) fn turn(
        &mut self,
        now: Instant,
        chosen: Option<SoundDevice>,
        lost: impl Fn(&T) -> bool,
        open: impl Fn(Option<&str>) -> Result<Box<T>, DeviceTrouble> + Send + 'static,
    ) {
        if chosen != self.chosen {
            *self = Self { chosen, ..Self::new(now) };
        }
        if self.open.as_ref().is_some_and(|device| lost(device)) {
            self.open = None;
            self.trouble = Some(DeviceTrouble::Missing);
            self.next_try = now;
        }
        if let Some(opening) = &self.opening {
            let opened = match opening.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(opened) => opened,
                Err(TryRecvError::Disconnected) => Err(DeviceTrouble::Other("it could not be opened".into())),
            };
            self.opening = None;
            match opened {
                Ok((device, asked)) => {
                    self.trouble = self.chosen.as_ref().filter(|_| !asked).map(|chosen| DeviceTrouble::Instead(chosen.name.clone()));
                    (self.open, self.instead, self.new, self.next_try) = (Some(device), !asked, true, now + DEVICE_RETRY);
                }
                // The system's goes on in its place.
                Err(_) if self.open.is_some() => self.next_try = now + DEVICE_RETRY,
                Err(trouble) => (self.trouble, self.next_try) = (Some(trouble), now + DEVICE_RETRY),
            }
        }
        if (self.open.is_none() || self.instead) && now >= self.next_try {
            let (done, opening) = mpsc::channel();
            let (id, only) = (self.chosen.as_ref().map(|chosen| chosen.id.clone()), self.open.is_some());
            let started = thread::Builder::new().name("crewcraft-device".into()).spawn(move || {
                let opened = open(id.as_deref()).map(|device| (device, true));
                let _ = done.send(match opened {
                    Err(_) if id.is_some() && !only => open(None).map(|device| (device, false)),
                    opened => opened,
                });
            });
            self.next_try = now + DEVICE_RETRY;
            self.opening = started.is_ok().then_some(opening);
        }
    }
}

struct Run {
    media: CallMedia,
    stay: Arc<Mutex<Stay>>,
    socket: Option<UdpSocket>,
    /// The way for when UDP does not get through, if the media server has one.
    stream: Option<Stream>,
    pictures: Pictures,
    told_pictures: CallPicturesState,
    desk: Arc<CallDesk>,
    microphone: Device<dyn CallMicrophone>,
    speaker: Device<dyn CallSpeaker>,
    /// Takes what the speaker plays back out of what the microphone takes.
    cleaner: Cleaner,
    /// When the next frame is due in place of a device that is not there.
    microphone_clock: Instant,
    speaker_clock: Instant,
    /// This person's next sender key, and when it is used.
    next_key: Option<(Instant, u64, Zeroizing<Vec<u8>>)>,
    /// The key id sent under now; 0 before the first.
    kid: u64,
    /// Everybody else's keys, as last ordered.
    others: OthersKeys,
    lost_told: bool,
    muted: bool,
    told: Option<CallSoundState>,
    report: Box<dyn Fn(Report) + Send>,
}

impl Run {
    fn run(mut self, orders: &Receiver<Order>) {
        let mut out = Vec::new();
        loop {
            loop {
                match orders.try_recv() {
                    Ok(order) => self.take(order),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.media.close(&mut out);
                        return self.send(&mut out);
                    }
                }
            }
            let now = Instant::now();
            if let Some((_, kid, key)) = self.next_key.take_if(|(at, ..)| *at <= now) {
                self.use_key(kid, &key);
            }
            self.receive(now);
            if let Some(stream) = &mut self.stream {
                stream.turn(now, &mut self.media);
            }
            self.sound(now);
            self.pictures.turn(now, &mut self.media);
            let next = self.media.poll(now, &mut out);
            self.send(&mut out);
            self.note(now);
            self.tell();
            thread::sleep(next.saturating_duration_since(Instant::now()).clamp(Duration::from_millis(1), STEP));
        }
    }

    fn take(&mut self, order: Order) {
        match order {
            Order::Connect(address) => {
                self.lost_told = false;
                match self.connect(&address) {
                    Some(offer) => (self.report)(Report::Offer(offer)),
                    None => self.lost(),
                }
            }
            Order::Answer(answer) => {
                if self.media.accept(&answer).is_err() {
                    self.lost();
                } else {
                    let server = self.socket.as_ref().and_then(|socket| socket.peer_addr().ok());
                    self.stream = server.zip(self.media.server_stream()).map(|(server, named)| Stream::new(Instant::now(), server.ip(), named));
                    self.stay.lock().unwrap_or_else(PoisonError::into_inner).answered();
                }
            }
            Order::Keys { kid, key, others } => {
                if self.kid == 0 {
                    self.use_key(kid, &key);
                } else if kid > self.kid && self.next_key.as_ref().is_none_or(|(_, next, _)| kid > *next) {
                    self.next_key = Some((Instant::now() + KEY_DELAY, kid, key));
                }
                self.set_others(others);
            }
            Order::Mute(muted) => self.muted = muted,
            Order::Camera(on) => self.pictures.camera(Instant::now(), &mut self.media, on),
            Order::OtherCamera => self.pictures.change_camera(),
            Order::Screen(share) => self.pictures.screen(Instant::now(), &mut self.media, share),
        }
    }

    fn use_key(&mut self, kid: u64, key: &[u8]) {
        if self.media.set_sender_key(kid, key).is_ok() {
            self.kid = kid;
        }
    }

    fn set_others(&mut self, others: OthersKeys) {
        for (person, before) in &self.others {
            // Not in the call now, or in it anew: a key of theirs is not theirs any more.
            let still = others.get(person).is_some_and(|keys| before.iter().all(|(kid, key)| keys.get(kid) == Some(key)));
            if !still {
                self.media.forget(person);
            }
        }
        for (person, keys) in &others {
            for (kid, key) in keys {
                let _ = self.media.set_key(person, *kid, key);
            }
        }
        self.others = others;
    }

    /// A socket towards `address`, and the offer for a session over it. Connected, it takes datagrams from the media
    /// server alone, and its own address is the one the server will see on this network.
    fn connect(&mut self, address: &str) -> Option<String> {
        let server = address.to_socket_addrs().ok()?.next()?;
        let any: SocketAddr = if server.is_ipv4() { (Ipv4Addr::UNSPECIFIED, 0).into() } else { (Ipv6Addr::UNSPECIFIED, 0).into() };
        let socket = UdpSocket::bind(any).ok()?;
        socket.connect(server).ok()?;
        socket.set_nonblocking(true).ok()?;
        let offer = self.media.offer(socket.local_addr().ok()?, Instant::now()).ok()?;
        self.socket = Some(socket);
        self.stream = None;
        Some(offer)
    }

    fn lost(&mut self) {
        if !std::mem::replace(&mut self.lost_told, true) {
            self.socket = None;
            self.stream = None;
            (self.report)(Report::Lost);
        }
    }

    fn receive(&mut self, now: Instant) {
        let Some(socket) = &self.socket else { return };
        let Ok(server) = socket.peer_addr() else { return };
        let mut buffer = [0_u8; 2_048];
        for _ in 0..MAX_DATAGRAMS {
            match socket.recv(&mut buffer) {
                Ok(length) => {
                    self.media.receive(now, server, buffer.get(..length).unwrap_or_default());
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => return,
                // One datagram that found no way (the server restarts); the session itself knows when it is over.
                Err(_) => {}
            }
        }
    }

    fn send(&mut self, out: &mut Vec<crewcraft_call_media::Datagram>) {
        for datagram in out.drain(..) {
            if datagram.stream {
                if let Some(stream) = &mut self.stream {
                    stream.send(&datagram);
                }
            } else if let Some(socket) = &self.socket {
                let _ = socket.send(&datagram.bytes);
            }
        }
    }

    /// Voice out and voices in, at the pace of the devices, or of the clock where there is none.
    fn sound(&mut self, now: Instant) {
        let (choice, devices) = (self.desk.choice(), self.desk.devices());
        self.microphone.turn(now, choice.microphone, |device| device.lost(), move |id| devices.microphone(id));
        let devices = self.desk.devices();
        self.speaker.turn(now, choice.speaker, |device| device.lost(), move |id| devices.speaker(id));

        // Another device: another delay and another echo.
        if std::mem::take(&mut self.microphone.new) | std::mem::take(&mut self.speaker.new) {
            self.cleaner = Cleaner::default();
        }

        if let Some(microphone) = self.microphone.open.as_mut() {
            while let Some(frame) = microphone.frame() {
                let frame = self.cleaner.clean(&frame);
                let _ = self.media.talk(now, (!self.muted).then_some(frame.as_slice()));
            }
            self.microphone_clock = now;
        } else {
            for _ in 0..due(&mut self.microphone_clock, now) {
                let _ = self.media.talk(now, None);
            }
        }
        if let Some(speaker) = self.speaker.open.as_mut() {
            for _ in 0..MAX_BEHIND {
                if !speaker.wants() {
                    break;
                }
                let frame = self.media.hear();
                self.cleaner.played(&frame);
                speaker.play(&frame);
            }
            self.speaker_clock = now;
        } else {
            for _ in 0..due(&mut self.speaker_clock, now) {
                self.media.hear();
            }
        }
    }

    /// Note how it goes, for the person and for the report at the end of the call.
    fn note(&mut self, now: Instant) {
        let mut stay = self.stay.lock().unwrap_or_else(PoisonError::into_inner);
        stay.connection(now, self.media.state() == State::Connected, || self.media.take_carried());
        let (microphone, speaker) = (&self.microphone, &self.speaker);
        stay.devices((microphone.open.is_some(), microphone.trouble.as_ref()), (speaker.open.is_some(), speaker.trouble.as_ref()));
    }

    /// Report what changed.
    fn tell(&mut self) {
        if self.media.state() == State::Lost {
            self.lost();
        }
        let state = CallSoundState {
            link: if self.media.state() == State::Connected { SoundLink::Connected } else { SoundLink::Connecting },
            muted: self.muted,
            microphone: self.microphone.trouble.clone(),
            speaker: self.speaker.trouble.clone(),
            speaking: self.media.speaking(),
            poor: self.stay.lock().unwrap_or_else(PoisonError::into_inner).poor_now(),
        };
        if self.told.as_ref() != Some(&state) {
            self.told = Some(state.clone());
            (self.report)(Report::State(state));
        }
        let pictures = self.pictures.state();
        if self.told_pictures != pictures {
            self.told_pictures.clone_from(&pictures);
            (self.report)(Report::Pictures(pictures));
        }
    }
}

/// How many frames are due since `clock`, which moves on by them.
fn due(clock: &mut Instant, now: Instant) -> u32 {
    let mut frames = 0;
    while *clock + FRAME <= now {
        *clock += FRAME;
        frames += 1;
        if frames == MAX_BEHIND {
            *clock = now;
            break;
        }
    }
    frames
}
