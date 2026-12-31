//! Real browsers as guests in a call (task T370n): the page from the real guest entrance, the real media server, and a
//! colleague with the app's own call code, all on this computer. Nothing of it can be reached from another one.
//!
//! `cargo run -p crewcraft-guest-web --example meet_lab -- <page folder> <folder for pictures and logs> chromium firefox`
//! after `cargo xtask guest-web --out <page folder>`. It needs the Debian packages `chromium-driver` and `firefox-esr`.
//! It is no test of `cargo test`, whose computers have no browsers.
#![allow(clippy::unwrap_used, clippy::panic)]

mod browser;

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{env, fs, thread};

use base64::{Engine, engine::general_purpose::STANDARD};
use browser::Browser;
use crewcraft_audio::FRAME_SAMPLES;
use crewcraft_call_crypto::{CallCrypto, Picture, Send};
use crewcraft_call_media::{CallMedia, Datagram, Seen};
use crewcraft_media::{Config, MediaServer};
use crewcraft_media_auth::Issuer;
use crewcraft_pki::Authority;
use crewcraft_proto::guest::{GuestDecision, GuestMeetingChange, GuestMeetingDraft, GuestReply, GuestState, JOIN_BEFORE_MS};
use crewcraft_server::device_session::RelayRefusal;
use crewcraft_server::guest_lab::{self, GuestLab, GuestRelay};
use crewcraft_server_core::calls::SealedKey;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::{GuestProof, MIN_LINK_MS};
use crewcraft_server_core::media::MediaIssuer;
use crewcraft_video::{Decoder, Encoder, Frame};

const HOST: &str = "ana.lee@example.org";
const MEDIA: &str = "media.example.org";
const WAIT: Duration = Duration::from_secs(20);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Media {
    server: Mutex<MediaServer>,
    issuer: Issuer,
    socket: UdpSocket,
    room: String,
    rooms: Arc<Mutex<DurableServer>>,
}

impl Media {
    fn join(&self, call: u64, person: &str, offer: &str) -> Result<String, String> {
        let credential = self.issuer.issue(call, &self.room, person, 1, MEDIA, now_ms()).unwrap();
        let joined = self.server.lock().unwrap().join(call, &credential, offer, Instant::now(), now_ms());
        joined.map(|joined| joined.answer).map_err(|error| format!("{error:?}"))
    }

    fn run(&self, stop: &AtomicBool) {
        let mut buffer = [0; 2048];
        while !stop.load(Ordering::Acquire) {
            let mut out = Vec::new();
            self.server.lock().unwrap().poll(Instant::now(), &mut out);
            for datagram in out {
                let _ = self.socket.send_to(&datagram.bytes, datagram.to);
            }
            while let Ok((count, from)) = self.socket.recv_from(&mut buffer) {
                self.server.lock().unwrap().receive(Instant::now(), from, &buffer[..count]);
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
}

impl GuestRelay for Media {
    fn join_guest(&self, _: IpAddr, proof: &GuestProof, offer: &str) -> Result<String, RelayRefusal> {
        let call = self.rooms.lock().unwrap().guest_media_call(proof, now_ms()).map_err(|_| RelayRefusal::Unavailable)?;
        println!("   guest:{} offers {} bytes", proof.guest, offer.len());
        self.join(call, &format!("guest:{}", proof.guest), offer).map_err(|error| {
            println!("   refused: {error}\n{offer}");
            RelayRefusal::Unavailable
        })
    }
}

/// What the colleague gets of the others.
#[derive(Default)]
struct Got {
    /// Decoded pictures of each person's camera or screen that is there now, and their size.
    pictures: BTreeMap<(String, bool), (usize, u32, u32)>,
    broken: usize,
    speaking: Vec<String>,
}

/// The colleague: a moving picture, a tone, and everybody else's pictures decoded.
fn colleague(media: &Media, call: u64, got: &Mutex<Got>, stop: &AtomicBool) {
    let socket = UdpSocket::bind((media.socket.local_addr().unwrap().ip(), 0)).unwrap();
    socket.set_nonblocking(true).unwrap();
    let mut line = CallMedia::new().unwrap();
    let offer = line.offer(socket.local_addr().unwrap(), Instant::now()).unwrap();
    line.accept(&media.join(call, HOST, &offer).unwrap()).unwrap();
    let mut crypto = CallCrypto::new(call, HOST).unwrap();
    let mut encoder = Encoder::new(20, 500_000);
    let mut decoders: BTreeMap<(String, bool), Decoder> = BTreeMap::new();
    let (mut buffer, mut step, mut next) = ([0; 2048], 0_u64, Instant::now());
    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        while let Ok((count, from)) = socket.recv_from(&mut buffer) {
            line.receive(now, from, &buffer[..count]);
        }
        if now >= next {
            next += Duration::from_millis(20);
            step += 1;
            // Two seconds of a tone, two of silence.
            let tone: Vec<f32> = (0..FRAME_SAMPLES).map(|n| if n / 60 % 2 == 0 { 0.2 } else { -0.2 }).collect();
            line.talk(now, (step % 200 < 100).then_some(tone.as_slice())).unwrap();
            line.hear();
            if step.is_multiple_of(3) {
                let (width, height) = (320_usize, 180_usize);
                let bar = usize::try_from(step).unwrap() * 2 % width;
                let mut i420 = vec![128_u8; width * height * 3 / 2];
                (0..width * height).for_each(|at| i420[at] = if (at % width).abs_diff(bar) < 20 { 235 } else { 60 });
                i420[width * height..width * height * 5 / 4].fill(170);
                let frame = Frame::new(width as u32, height as u32, i420).unwrap();
                if let Some(encoded) = encoder.encode(&frame, line.wants_keyframe(Picture::Camera)) {
                    line.show(now, Picture::Camera, &encoded.data).unwrap();
                }
            }
            if step.is_multiple_of(10) {
                let mut rooms = media.rooms.lock().unwrap();
                rooms.call_heartbeat(&media.room, HOST, call, now_ms()).unwrap();
                let known = rooms.open_call(&media.room).unwrap().clone();
                let boxes = known.sealed.iter().filter(|((to, _, _), _)| to == HOST).map(|((_, from, kid), of)| ((from.clone(), *kid), of.clone()));
                for send in crypto.step(&known.keys, &boxes.collect()).unwrap() {
                    match send {
                        Send::Publish(key) => rooms.call_key(&media.room, HOST, call, key, now_ms()).unwrap(),
                        Send::Seal { to, kid, sealed } => {
                            rooms.call_seal(&media.room, HOST, call, SealedKey { to: &to, kid, sealed }, now_ms()).unwrap();
                        }
                    }
                }
                drop(rooms);
                line.set_sender_key(crypto.sending_kid(), crypto.sender_key()).unwrap();
                for (person, keys) in crypto.received() {
                    keys.iter().for_each(|(kid, key)| line.set_key(&person, *kid, key).unwrap());
                }
            }
            for seen in line.watch(now) {
                let mut got = got.lock().unwrap();
                match seen {
                    Seen::Gone { person, picture } => {
                        got.pictures.remove(&(person.clone(), picture == Picture::Screen));
                        decoders.remove(&(person, picture == Picture::Screen));
                    }
                    Seen::NoRoom { person, .. } => println!("   no room for {person}"),
                    Seen::Frame { person, picture, data } => {
                        let which = (person.clone(), picture == Picture::Screen);
                        match decoders.entry(which.clone()).or_default().decode(&data) {
                            Ok(Some(image)) => {
                                let shown = got.pictures.entry(which).or_default();
                                *shown = (shown.0 + 1, image.width, image.height);
                            }
                            Ok(None) => {}
                            Err(_) => {
                                got.broken += 1;
                                line.broken(&person, picture);
                            }
                        }
                    }
                }
            }
            got.lock().unwrap().speaking = line.speaking();
        }
        let mut out: Vec<Datagram> = Vec::new();
        line.poll(now, &mut out);
        for datagram in out {
            let _ = socket.send_to(&datagram.bytes, datagram.to);
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// Wait until `done`, and say how long it took.
fn until(what: &str, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if done() {
            println!("ok {what} ({:.1} s)", start.elapsed().as_secs_f32());
            return true;
        }
        if start.elapsed() > WAIT {
            println!("FAILED {what}");
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// An address of this computer that is not the loopback one, which browsers do not use for calls.
fn own_address() -> Ipv4Addr {
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    // Nothing is sent: this asks only which address would be used.
    probe.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).unwrap();
    match probe.local_addr().unwrap().ip() {
        IpAddr::V4(ip) => ip,
        IpAddr::V6(ip) => panic!("{ip} is no IPv4 address"),
    }
}

/// The entrance as it faces the internet (task T370p), for this computer only.
fn entrance(folder: &Path, page: &Path) -> GuestLab {
    let data = folder.join(format!("entrance-{}", now_ms()));
    fs::create_dir(&data).unwrap();
    let ca = Authority::create_root("Lab CA", now_ms()).unwrap();
    let new = ca.server_certificate("localhost", now_ms()).unwrap();
    let pem = |label: &str, der: &[u8]| format!("-----BEGIN {label}-----\n{}\n-----END {label}-----\n", STANDARD.encode(der));
    fs::write(data.join("guests.pem"), new.chain.iter().map(|der| pem("CERTIFICATE", der)).collect::<String>()).unwrap();
    fs::write(data.join("guests-key.pem"), pem("PRIVATE KEY", &new.key_pkcs8)).unwrap();
    #[cfg(unix)]
    fs::set_permissions(data.join("guests-key.pem"), std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    // The address stands in the settings before it is listened on.
    let address = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap();
    let page = fs::canonicalize(page).unwrap();
    let settings = format!(
        "[guests]\nlisten = \"{address}\"\nhost = \"localhost:{}\"\ncertificate = \"guests.pem\"\nkey = \"guests-key.pem\"\npage = \"{}\"\n",
        address.port(),
        page.display().to_string().replace('\\', "\\\\")
    );
    fs::write(data.join(guest_lab::public::GUESTS_FILE), settings).unwrap();
    guest_lab::load(&data).unwrap().unwrap()
}

fn setup(folder: &Path) -> (DurableServer, String, u64, String) {
    let mut rooms = DurableServer::open(&folder.join(format!("rooms-{}", now_ms()))).unwrap();
    let room = rooms.create_room(HOST, "Planning").unwrap();
    let draft = GuestMeetingDraft {
        room: room.clone(),
        start_ms: now_ms(),
        duration: 30,
        title: "Planning".into(),
        agenda: String::new(),
        host_name: "Ana Lee".into(),
        expires_ms: now_ms() + MIN_LINK_MS,
        lobby: true,
        confirm_direct: false,
    };
    let (meeting, code) = scheduled(&mut rooms, draft);
    (rooms, room, meeting, code)
}

fn scheduled(rooms: &mut DurableServer, draft: GuestMeetingDraft) -> (u64, String) {
    let GuestReply::Created { lobby, code } = rooms.guest_meeting_save(HOST, &GuestMeetingChange::Create(draft), now_ms()).unwrap() else {
        panic!("expected a new meeting");
    };
    (lobby.meeting, code.0.clone())
}

/// Another meeting, which opens to its guests so soon (task T370s).
fn soon(rooms: &mut DurableServer, room: &str, opens_in_ms: u64) -> (u64, String) {
    let draft = GuestMeetingDraft {
        room: room.to_owned(),
        start_ms: now_ms() + opens_in_ms + JOIN_BEFORE_MS,
        duration: 30,
        title: "Review".into(),
        agenda: String::new(),
        host_name: "Ana Lee".into(),
        expires_ms: now_ms() + MIN_LINK_MS,
        lobby: true,
        confirm_direct: false,
    };
    scheduled(rooms, draft)
}

fn main() {
    let mut args = env::args().skip(1);
    let (page, folder) = (PathBuf::from(args.next().unwrap()), PathBuf::from(args.next().unwrap()));
    let names: Vec<String> = args.collect();
    fs::create_dir_all(&folder).unwrap();
    let (rooms, room, meeting, code) = setup(&folder);
    let rooms = Arc::new(Mutex::new(rooms));
    let socket = UdpSocket::bind((own_address(), 0)).unwrap();
    socket.set_nonblocking(true).unwrap();
    let key = Issuer::generate().unwrap();
    let issuer = Issuer::from_pkcs8(&key).unwrap();
    let address: SocketAddr = socket.local_addr().unwrap();
    rooms.lock().unwrap().set_media(MediaIssuer::new(Issuer::from_pkcs8(&key).unwrap(), MEDIA, &address.to_string()));
    let server = Mutex::new(MediaServer::new(Config { server_name: MEDIA.to_owned(), trusted_key: issuer.public_key(), address }));
    let media = Arc::new(Media { server, issuer, socket, room: room.clone(), rooms: rooms.clone() });

    let entrance = entrance(&folder, &page).with_media(media.clone());
    let gate = entrance.entrance().unwrap().gate(meeting, now_ms() + MIN_LINK_MS);
    let (authority, gates) = (entrance.authority().to_owned(), entrance.entrance().unwrap());
    let url = format!("https://{authority}/m/{gate}#{code}");
    let stop = Arc::new(AtomicBool::new(false));
    let got = Arc::new(Mutex::new(Got::default()));
    let entrance: thread::JoinHandle<io::Result<()>> = {
        let (stop, rooms) = (stop.clone(), rooms.clone());
        thread::spawn(move || entrance.serve(&stop, rooms, now_ms))
    };
    {
        let (stop, media) = (stop.clone(), media.clone());
        thread::spawn(move || media.run(&stop));
    }
    let early = || {
        let (meeting, code) = soon(&mut rooms.lock().unwrap(), &room, 12_000);
        format!("https://{authority}/m/{}#{code}", gates.gate(meeting, now_ms() + MIN_LINK_MS))
    };
    let failed = visit(
        &names,
        (&url, &early),
        &folder,
        &rooms,
        meeting,
        &|| {
            let call = rooms.lock().unwrap().join_meeting(HOST, meeting, now_ms()).unwrap().1;
            let (media, got, stop) = (media.clone(), got.clone(), stop.clone());
            thread::spawn(move || colleague(&media, call, &got, &stop));
        },
        &got,
    );
    stop.store(true, Ordering::Release);
    entrance.join().unwrap().unwrap();
    println!("failed: {failed}");
    std::process::exit(i32::from(failed > 0));
}

type Rooms = Mutex<DurableServer>;

/// What the colleague says of the last guest who gave this name.
fn decide(rooms: &Rooms, meeting: u64, name: &str, decision: GuestDecision) {
    let mut rooms = rooms.lock().unwrap();
    let lobby = rooms.guest_lobby(HOST, meeting, now_ms()).unwrap();
    let guest = lobby.entries.iter().rfind(|guest| guest.name == name).unwrap().guest;
    rooms.guest_lobby_decide(HOST, meeting, guest, lobby.revision, decision, now_ms()).unwrap();
}

fn visit(
    names: &[String],
    (url, early): (&str, &dyn Fn() -> String),
    folder: &Path,
    rooms: &Rooms,
    meeting: u64,
    start_call: &dyn Fn(),
    got: &Mutex<Got>,
) -> usize {
    let mut failed = 0;
    let mut check = |good: bool| failed += usize::from(!good);
    let mut browsers: Vec<Browser> = names.iter().map(|name| Browser::start(name, folder)).collect();
    let shot = |browser: &mut Browser, what: &str| {
        let path = folder.join(format!("{}-{what}.png", browser.name));
        browser.picture(&path);
    };
    for browser in &mut browsers {
        let name = browser.name.clone();
        browser.open(url);
        if !until(&format!("{name}: the door"), || browser.text("#door-title") == "Join Planning") {
            shot(browser, "stuck");
            panic!("the page says {:?}, the browser {:?}", browser.text("body"), browser.complaints());
        }
        for button in ["#door-mic", "#door-camera"] {
            browser.click(button);
        }
        check(until(&format!("{name}: its own camera"), || browser.number("#preview", "videoWidth") > 0.0));
        check(until(&format!("{name}: its own microphone"), || browser.number("#level", "value") > 0.05));
        shot(browser, "door");
        browser.write("#name", &format!("Guest of {name}"));
        browser.click("#knock");
        check(until(&format!("{name}: waits"), || browser.text("#waiting-title") == "Waiting to be let in"));
        decide(rooms, meeting, &format!("Guest of {name}"), GuestDecision::Admit);
        check(until(&format!("{name}: is in"), || browser.text("#waiting-title").starts_with("You are in")));
        check(until(&format!("{name}: its tab says so"), || browser.title() == "You are in: Planning"));
        shot(browser, "early");
    }
    start_call();
    for browser in &mut browsers {
        let name = browser.name.clone();
        if !until(&format!("{name}: in the call"), || browser.text("#status") == "You are in the call.") {
            shot(browser, "stuck");
            panic!("the browser says {:#?}", browser.complaints());
        }
        let others = names.len();
        check(until(&format!("{name}: sees {others} others"), || browser.count(".tile:not(#own) video") == others));
        let picture = ".tile:not(#own) video";
        check(until(&format!("{name}: their picture is there"), || browser.number(picture, "videoWidth") > 0.0));
        let before = browser.number(picture, "currentTime");
        check(until(&format!("{name}: and moves"), || browser.number(picture, "currentTime") > before + 1.0));
        check(until(&format!("{name}: hears somebody"), || browser.count("#people li[data-speaking]") > 0));
        shot(browser, "call");
    }
    let of = |got: &Got, screen: bool| got.pictures.iter().filter(|((_, is), shown)| *is == screen && shown.0 > 20).count();
    check(until("the colleague sees every guest's camera", || of(&got.lock().unwrap(), false) == names.len()));
    check(until("the colleague hears a guest", || !got.lock().unwrap().speaking.is_empty()));
    println!("   {:?}", got.lock().unwrap().pictures);
    if let Some(browser) = browsers.iter_mut().find(|browser| browser.name == "chromium") {
        browser.click("#camera");
        check(until("a camera that goes off is gone for the colleague", || of(&got.lock().unwrap(), false) == names.len() - 1));
        browser.click("#camera");
        check(until("and comes back", || of(&got.lock().unwrap(), false) == names.len()));
        browser.click("#screen");
        check(until("the colleague sees a shared screen", || of(&got.lock().unwrap(), true) == 1));
        shot(browser, "shares");
    }
    if let Some(browser) = browsers.iter_mut().find(|browser| browser.name == "firefox") {
        check(until("firefox: sees the shared screen", || browser.number(".tile.screen video", "videoWidth") > 0.0) || names.len() == 1);
        shot(browser, "screen");
    }
    println!("   broken frames: {}", got.lock().unwrap().broken);
    for browser in &mut browsers {
        for line in browser.complaints() {
            println!("   {} says {line}", browser.name);
        }
        let name = browser.name.clone();
        browser.click("#leave");
        check(until(&format!("{name}: left"), || browser.text("#over-title") == "You left the meeting"));
        shot(browser, "over");
    }
    for browser in &mut browsers {
        let name = browser.name.clone();
        browser.size(if name == "firefox" { 450 } else { 390 }, 900);
        browser.click("#theme-dark + span");
        shot(browser, "over-phone");
        // Another page of the same site first: only the code would change otherwise, and the page would stay.
        browser.open("about:blank");
        browser.open(url);
        check(until(&format!("{name}: the door again"), || browser.text("#door-title") == "Join Planning"));
        check(until(&format!("{name}: is dark still"), || browser.count(":root[data-theme=dark]") == 1));
        browser.click("#door-camera");
        browser.click("#door-mic");
        check(until(&format!("{name}: its camera again"), || browser.number("#preview", "videoWidth") > 0.0));
        shot(browser, "door-phone");
        browser.write("#name", "Back again");
        browser.click("#knock");
        check(until(&format!("{name}: waits again"), || browser.text("#waiting-title") == "Waiting to be let in"));
        decide(rooms, meeting, "Back again", GuestDecision::Admit);
        check(until(&format!("{name}: in the call again"), || browser.text("#status") == "You are in the call."));
        check(until(&format!("{name}: sees the colleague again"), || browser.number(".tile:not(#own) video", "videoWidth") > 0.0));
        shot(browser, "call-phone");
        // Nobody presses Leave: the page is just closed.
        browser.close();
        check(until(&format!("{name}: whoever closes the page is gone"), || {
            let lobby = rooms.lock().unwrap().guest_lobby(HOST, meeting, now_ms()).unwrap();
            !lobby.entries.iter().any(|guest| guest.name == "Back again" && guest.state == GuestState::Admitted)
        }));
        browser.open(url.split('#').next().unwrap());
        check(until(&format!("{name}: asks for a code"), || browser.number("#code", "offsetWidth") > 0.0));
        browser.write("#code", "ABCD");
        browser.click("#code-form button");
        check(until(&format!("{name}: a wrong code is refused"), || browser.text("#trouble").starts_with("There is no open meeting")));
        shot(browser, "code-phone");
        browser.open("about:blank");
        browser.open(&early());
        check(until(&format!("{name}: a meeting that is not open yet"), || browser.text("#waiting-title") == "The meeting is not open yet"));
        println!("   {}", browser.text("#waiting-text"));
        shot(browser, "soon-phone");
        check(until(&format!("{name}: opens by itself"), || browser.text("#door-title") == "Join Review"));
    }
    check(until("the colleague sees nobody", || got.lock().unwrap().pictures.is_empty()));
    failed
}
