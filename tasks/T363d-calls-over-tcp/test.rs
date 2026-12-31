//! T363d: a call from a network that lets no UDP through goes over TCP, to the media server that also listens there.
//! The app's own call thread and the media server's own loop, over loopback; the blocked network is an address that
//! swallows what is sent to it. Nobody else gets a byte from the TCP address, and nobody can fill it up.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::f32::consts::TAU;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::call_sound::{CallDesk, CallDevices, CallMicrophone, CallSound, CallSpeaker, Order, OthersKeys, Report};
use crewcraft_call_media::{CallMedia, State};
use crewcraft_media::streams::Streams;
use crewcraft_media::{MediaServer, config, intake, serve};
use crewcraft_media_auth::Issuer;
use crewcraft_ui_model::{DeviceChoice, DeviceTrouble, SoundDevices, SoundLink};

const MEDIA: &str = "media.example.org";
const ANA: &str = "ana@example.org";
const BEN: &str = "ben@example.org";
const CALL: u64 = 7;
const SAMPLES: usize = 960;
const FRAME: Duration = Duration::from_millis(20);

fn now_ms() -> u64 {
    u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap()
}

fn key(person: &str) -> Vec<u8> {
    format!("{person:032}").into_bytes()
}

/// A media server's parts, on loopback; `tcp` are its lines about TCP.
fn bind(issuer: &Issuer, tcp: &str) -> (UdpSocket, MediaServer, Option<Streams>) {
    let text = format!("[media]\nserver-name = \"{MEDIA}\"\nlisten = \"127.0.0.1:0\"\nchat-server-key = \"key\"\n{tcp}");
    let config = config::MediaConfig { settings: config::parse(&text).unwrap(), trusted_key: issuer.public_key() };
    let (socket, mut server) = serve::bind(&config).unwrap();
    let streams = Streams::bind(&config.settings, &mut server).unwrap();
    (socket, server, streams)
}

/// The same, running.
struct Running {
    address: SocketAddr,
    handle: intake::Handle,
    issuer: Issuer,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Running {
    fn start(tcp: &str) -> Self {
        let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
        let (socket, server, streams) = bind(&issuer, tcp);
        let (handle, mut requests) = intake::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (address, flag) = (socket.local_addr().unwrap(), stop.clone());
        let thread = thread::spawn(move || serve::run_with(&socket, streams, server, &mut requests, &flag).unwrap());
        Self { address, handle, issuer, stop, thread: Some(thread) }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.thread.take().unwrap().join();
    }
}

/// Somebody's devices: a microphone that hums in syllables, a speaker that measures.
struct Devices {
    tone: f32,
    loudest: Arc<Mutex<f32>>,
}

struct Hum(f32, Instant, usize);
struct Ear(Arc<Mutex<f32>>, Instant);

impl CallDevices for Devices {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Ok(SoundDevices::default())
    }
    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        Ok(Box::new(Hum(self.tone, Instant::now(), 0)))
    }
    fn speaker(&self, _: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        Ok(Box::new(Ear(self.loudest.clone(), Instant::now())))
    }
}

impl CallMicrophone for Hum {
    fn frame(&mut self) -> Option<Vec<f32>> {
        if Instant::now() < self.1 {
            return None;
        }
        self.1 += FRAME;
        self.2 += SAMPLES;
        let syllable = 5 * SAMPLES;
        let taken = (self.2 - SAMPLES..self.2).map(|at| {
            let (which, part) = (at / syllable, (at % syllable) as f32);
            let pitch = self.0 * (0.92 + 0.02 * (which * 5 % 8) as f32);
            0.3 * (1.0 - (TAU * part / syllable as f32).cos()) * (TAU * pitch * part / 48_000.0).sin()
        });
        Some(taken.collect())
    }
    fn lost(&self) -> bool {
        false
    }
}

impl CallSpeaker for Ear {
    fn wants(&self) -> bool {
        Instant::now() >= self.1
    }
    fn play(&mut self, samples: &[f32]) {
        self.1 += FRAME;
        let mut loudest = self.0.lock().unwrap();
        *loudest = samples.iter().fold(*loudest, |loudest, sample| loudest.max(sample.abs()));
    }
    fn lost(&self) -> bool {
        false
    }
}

/// A person's app in the call.
struct App {
    sound: CallSound,
    reports: Receiver<Report>,
    heard: Arc<Mutex<f32>>,
}

impl App {
    /// In the call, with the media server at `address`.
    fn join(running: &Running, person: &str, other: &str, address: SocketAddr) -> Self {
        let heard = Arc::new(Mutex::new(0.0));
        let tone = if person == ANA { 300.0 } else { 700.0 };
        let desk = CallDesk::new(Arc::new(Devices { tone, loudest: heard.clone() }), DeviceChoice::default());
        let (tell, reports) = mpsc::channel();
        let sound = CallSound::start(Arc::new(desk), false, move |report| drop(tell.send(report))).unwrap();
        let others = OthersKeys::from([(other.to_owned(), [(1, key(other).into())].into())]);
        sound.order(Order::Keys { kid: 1, key: key(person).into(), others });
        sound.order(Order::Connect(address.to_string()));
        let mut app = Self { sound, reports, heard };
        let number = u64::from(person == ANA) + 1;
        let credential = running.issuer.issue(CALL, "general", person, number, MEDIA, now_ms()).unwrap();
        let offer = app.next(|report| if let Report::Offer(offer) = report { Some(offer) } else { None });
        app.sound.order(Order::Answer(running.handle.join(CALL, &credential, &offer).unwrap().answer));
        app
    }

    /// Wait for a report.
    fn next<T>(&mut self, wanted: impl Fn(Report) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let report = self.reports.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap();
            if let Some(wanted) = wanted(report) {
                return wanted;
            }
        }
    }

    fn connects(&mut self) {
        self.next(|report| matches!(report, Report::State(state) if state.link == SoundLink::Connected).then_some(()));
    }

    fn hears(&self) {
        let end = Instant::now() + Duration::from_secs(10);
        *self.heard.lock().unwrap() = 0.0;
        while *self.heard.lock().unwrap() < 0.05 {
            assert!(Instant::now() < end, "nothing was heard");
            thread::sleep(FRAME);
        }
    }
}

#[test]
fn a_call_gets_through_where_udp_does_not() {
    let running = Running::start("tcp-listen = \"127.0.0.1:0\"\n");
    // Ana's network swallows her UDP; Ben's does not.
    let hole = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut ana = App::join(&running, ANA, BEN, hole.local_addr().unwrap());
    let mut ben = App::join(&running, BEN, ANA, running.address);
    ben.connects();
    ana.connects();
    ana.hears();
    ben.hears();
    // It stays: a session of which nothing is heard is over after some seconds.
    thread::sleep(Duration::from_secs(6));
    ana.hears();
    ben.hears();
    let lost = |app: &App| app.reports.try_iter().any(|report| matches!(report, Report::Lost));
    assert!(!lost(&ana) && !lost(&ben));
}

#[test]
fn where_udp_gets_through_nothing_connects_and_without_the_setting_nothing_can() {
    let door = TcpListener::bind("127.0.0.1:0").unwrap();
    door.set_nonblocking(true).unwrap();
    let named = door.local_addr().unwrap();
    let running = Running::start(&format!("tcp-listen = \"127.0.0.1:0\"\ntcp-public-address = \"{named}\"\n"));
    let mut ana = App::join(&running, ANA, BEN, running.address);
    ana.connects();
    let hole = UdpSocket::bind("127.0.0.1:0").unwrap();
    let ben = App::join(&running, BEN, ANA, hole.local_addr().unwrap());
    // Ben's app comes to the address that was named, Ana's does not.
    let connections = Arc::new(AtomicUsize::new(0));
    let end = Instant::now() + Duration::from_secs(4);
    let mut open = Vec::new();
    while Instant::now() < end {
        if let Ok((stream, _)) = door.accept() {
            connections.fetch_add(1, Ordering::SeqCst);
            open.push(stream);
        }
        thread::sleep(FRAME);
    }
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    drop(ben);

    let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
    let (_, mut server, streams) = bind(&issuer, "");
    assert!(streams.is_none());
    let mut media = CallMedia::new().unwrap();
    let offer = media.offer("127.0.0.1:5000".parse().unwrap(), Instant::now()).unwrap();
    let credential = issuer.issue(CALL, "general", ANA, 1, MEDIA, now_ms()).unwrap();
    let answer = server.join(CALL, &credential, &offer, Instant::now(), now_ms()).unwrap().answer;
    assert!(!answer.to_lowercase().contains("tcptype"));
    media.accept(&answer).unwrap();
    assert_eq!(media.server_stream(), None);
}

/// What the server did with a connection: `None` if it is open, else what it sent before it closed it.
fn end_of(stream: &mut TcpStream) -> Option<Vec<u8>> {
    stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    let mut got = Vec::new();
    match stream.read_to_end(&mut got) {
        Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            assert_eq!(got, b"", "a stranger got something");
            None
        }
        // Closed with bytes of ours unread: a reset.
        Ok(_) | Err(_) => Some(got),
    }
}

/// Connections as the server takes them, at a time the test makes up.
struct Door {
    server: MediaServer,
    streams: Streams,
    address: SocketAddr,
    now: Instant,
}

impl Door {
    fn new(issuer: &Issuer) -> Self {
        let (_, server, streams) = bind(issuer, "tcp-listen = \"127.0.0.1:0\"\n");
        let streams = streams.unwrap();
        Self { address: streams.local_addr().unwrap(), server, streams, now: Instant::now() }
    }

    fn knock(&mut self, says: &[u8]) -> TcpStream {
        let mut stream = TcpStream::connect(self.address).unwrap();
        stream.write_all(says).unwrap();
        self.later(Duration::from_millis(10));
        stream
    }

    /// Two looks: what was sent on loopback just before the first is there by the second.
    fn later(&mut self, time: Duration) {
        self.now += time;
        self.streams.turn(self.now, &mut self.server);
        thread::sleep(Duration::from_millis(5));
        self.now += Duration::from_millis(10);
        self.streams.turn(self.now, &mut self.server);
    }
}

fn framed(datagram: &[u8]) -> Vec<u8> {
    [&u16::try_from(datagram.len()).unwrap().to_be_bytes(), datagram].concat()
}

#[test]
fn strangers_get_nothing_and_cannot_fill_it_up() {
    let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
    let mut door = Door::new(&issuer);
    // A binding request that knows no password.
    let mut stun = vec![0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42];
    stun.extend([7; 12]);
    for says in [b"GET / HTTP/1.1\r\n\r\n".to_vec(), framed(&stun), framed(b"hello"), vec![0xff; 3_000]] {
        assert_eq!(end_of(&mut door.knock(&says)), Some(Vec::new()));
    }
    // Who says nothing, or half of something, has a few seconds.
    let (mut silent, mut half) = (door.knock(b""), door.knock(&framed(&stun)[..9]));
    assert_eq!((end_of(&mut silent), end_of(&mut half)), (None, None));
    door.later(Duration::from_secs(6));
    assert_eq!((end_of(&mut silent), end_of(&mut half)), (Some(Vec::new()), Some(Vec::new())));

    // One address has room for some of them, and gets it back when they are gone.
    let mut crowd: Vec<TcpStream> = (0..40).map(|_| door.knock(b"")).collect();
    let waiting = crowd.iter_mut().filter_map(|stream| end_of(stream).is_none().then_some(())).count();
    assert!(waiting > 4 && waiting < 40, "{waiting}");
    door.later(Duration::from_secs(6));
    assert_eq!(end_of(&mut door.knock(b"")), None);
}

#[test]
fn a_connection_ends_some_time_after_its_session() {
    let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
    let mut door = Door::new(&issuer);
    let mut media = CallMedia::new().unwrap();
    let offer = media.offer("127.0.0.1:5000".parse().unwrap(), door.now).unwrap();
    let credential = issuer.issue(CALL, "general", ANA, 1, MEDIA, now_ms()).unwrap();
    media.accept(&door.server.join(CALL, &credential, &offer, door.now, now_ms()).unwrap().answer).unwrap();
    let named = media.server_stream().unwrap();
    assert_eq!(named, door.address);
    let mut stream = TcpStream::connect(named).unwrap();
    media.stream_opened(stream.local_addr().unwrap()).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    let mut arrived = Vec::new();
    while media.state() != State::Connected {
        assert!(Instant::now() < end, "the session did not connect");
        let mut out = Vec::new();
        media.poll(door.now, &mut out);
        for datagram in out.iter().filter(|datagram| datagram.stream) {
            stream.write_all(&framed(&datagram.bytes)).unwrap();
        }
        door.later(Duration::from_millis(10));
        let mut out = Vec::new();
        door.server.poll(door.now, &mut out);
        out.iter().filter(|datagram| datagram.stream).for_each(|datagram| door.streams.send(datagram.to, &datagram.bytes));
        let mut buffer = [0; 4_096];
        if let Ok(length) = stream.read(&mut buffer) {
            arrived.extend_from_slice(&buffer[..length]);
        }
        while arrived.len() >= 2 && arrived.len() >= 2 + usize::from(u16::from_be_bytes([arrived[0], arrived[1]])) {
            let length = 2 + usize::from(u16::from_be_bytes([arrived[0], arrived[1]]));
            media.receive_stream(door.now, named, &arrived[2..length]);
            arrived.drain(..length);
        }
    }
    // Longer than a stranger may take.
    door.later(Duration::from_secs(8));
    assert_eq!(end_of(&mut stream), None);
    assert_eq!(door.server.end_call(CALL), 1);
    door.later(Duration::from_secs(40));
    assert!(end_of(&mut stream).is_some());
}

#[test]
fn the_settings_name_an_address_that_can_be_reached() {
    let settings = |listen: &str, more: &str| {
        config::parse(&format!("[media]\nserver-name = \"{MEDIA}\"\nlisten = \"{listen}\"\nchat-server-key = \"key\"\n{more}"))
    };
    let public = "public-address = \"203.0.113.10:3478\"\n";
    let named = |more: &str| {
        let settings = settings("127.0.0.1:0", &format!("tcp-listen = \"127.0.0.1:0\"\n{more}")).unwrap();
        let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
        let (_, mut server, _) = bind(&issuer, "");
        let streams = Streams::bind(&settings, &mut server).unwrap().unwrap();
        (server.stream_address().unwrap(), streams.local_addr().unwrap())
    };
    let (address, bound) = named("");
    assert_eq!(address, bound);
    let (address, bound) = named(public);
    assert_eq!(address, SocketAddr::new("203.0.113.10".parse().unwrap(), bound.port()));
    assert_eq!(named(&format!("{public}tcp-public-address = \"203.0.113.11:443\"\n")).0, "203.0.113.11:443".parse().unwrap());

    assert!(settings("0.0.0.0:3478", &format!("{public}tcp-listen = \"0.0.0.0:443\"\n")).is_ok());
    assert!(settings("127.0.0.1:3478", "tcp-listen = \"0.0.0.0:443\"\n").is_err(), "no address to name");
    assert!(settings("127.0.0.1:3478", "tcp-public-address = \"203.0.113.10:443\"\n").is_err(), "nothing listens");
    assert!(settings("127.0.0.1:3478", "tcp-listen = \"127.0.0.1:0\"\ntcp-public-address = \"0.0.0.0:443\"\n").is_err());
}
