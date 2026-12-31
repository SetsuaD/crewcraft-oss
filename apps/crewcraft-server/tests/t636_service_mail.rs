//! T636: a room gets an address, and the mail its named senders write to it is posted there. Against the real server
//! program and over a real connection, as a mail server makes it: with the files; once, however often it is brought; from
//! nobody else; and it is taken only once it is posted, so that a mail server keeps what could not be. Unix (the commands
//! reach a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli;
use crewcraft::service_mail::{self, MAX_ADDRESSES, MAX_MAIL, MailError, Mailbox, Note};
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::durable::{DEFAULT_QUOTA, DurableServer, StoredFile};
use crewcraft_server_core::room::Role;

const ANA: &str = "ana@example.org";
const HELPER: &str = "service:helper";
const WAIT: Duration = Duration::from_secs(10);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc636{name}{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Run the server binary with no terminal, as a script does: what it printed, or why it failed.
fn server(command: &str, data: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new(env!("CARGO_BIN_EXE_crewcraft-server")).arg(command).arg(data).args(args).stdin(Stdio::null()).output().unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
    if output.status.success() { Ok(text(output.stdout)) } else { Err(text(output.stderr)) }
}

/// `serve`, running until it is dropped. Every change is on disk before it is answered, so nothing is lost by that.
struct Serving(Child);

impl Serving {
    fn start(data: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_crewcraft-server"))
            .arg("serve")
            .arg(data)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut first = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut first).unwrap();
        let serving = Self(child);
        assert!(first.starts_with("CrewCraft listening on"), "{first}");
        serving
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// With the server stopped, change its rooms as people would from their apps.
fn meanwhile<T>(data: &Path, change: impl FnOnce(&mut DurableServer) -> T) -> T {
    let (mut installation, _) = server_install::open(data, wall_ms()).unwrap();
    change(&mut installation.rooms)
}

/// Ana's rooms "Hours" and "Lunch" with the service in each, the server that has them, and the store of the
/// enrolled service, which may read them.
struct Fixture {
    data: PathBuf,
    store: PathBuf,
    serving: Option<Serving>,
    _scratch: Scratch,
}

const HOURS: &str = "hours";
const LUNCH: &str = "lunch";

impl Fixture {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(name);
        let data = scratch.0.join("data");
        // The recorded listen address cannot be port zero.
        let listen = format!("127.0.0.1:{}", port::free_port()).parse().unwrap();
        drop(server_install::create(&data, &ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen }, wall_ms()).unwrap());
        let invitation = scratch.0.join("invitation");
        server("service", &data, &["helper", "--invitation-file", invitation.to_str().unwrap()]).unwrap();
        let store = scratch.0.join("store");
        let mut fixture = Self { data, store, serving: None, _scratch: scratch };
        fixture.away(|rooms| {
            for name in ["Hours", "Lunch"] {
                let room = rooms.create_room(ANA, name).unwrap();
                rooms.post(&room, ANA, "from before", wall_ms()).unwrap();
                rooms.add_member(&room, ANA, HELPER, Role::Member).unwrap();
            }
            for room in [HOURS, LUNCH] {
                assert!(rooms.let_service_read(room, ANA, HELPER, true, wall_ms()).unwrap());
            }
        });
        let link = service_cli::read_invitation(&mut File::open(&invitation).unwrap()).unwrap();
        service_cli::enroll(&link, &fixture.store, "host-1", WAIT).unwrap();
        fixture
    }

    /// Change the rooms as people would from their apps, with the server stopped, and start it again.
    fn away<T>(&mut self, change: impl FnOnce(&mut DurableServer) -> T) -> T {
        self.serving = None;
        let done = meanwhile(&self.data, change);
        self.serving = Some(Serving::start(&self.data));
        done
    }
}

impl Fixture {
    /// Listen as `service mail ... listen` does, and what it noted.
    fn listen(&self) -> (SocketAddr, Receiver<Note>) {
        let listener = service_mail::listen("127.0.0.1:0".parse().unwrap(), &[]).unwrap();
        let address = listener.local_addr().unwrap();
        let (told, notes) = mpsc::channel();
        let store = self.store.clone();
        thread::spawn(move || service_mail::serve(&listener, Vec::new(), &store, WAIT, move |note| drop(told.send(note))));
        assert_eq!(notes.recv_timeout(WAIT).unwrap(), Note::Admitted);
        (address, notes)
    }

    fn add(&self, name: &str, room: &str, senders: &[&str]) {
        let senders: Vec<String> = senders.iter().map(|sender| (*sender).to_owned()).collect();
        service_mail::add(&self.store, name, room, &senders).unwrap();
    }

    /// The service's texts in `room`.
    fn texts(&self, room: &str) -> Vec<String> {
        let (read, _) = service_cli::read_keeping(&self.store, room, 0, WAIT).unwrap();
        read.page.rows.iter().filter(|row| row.author == HELPER).map(|row| row.text.clone()).collect()
    }

    /// The files in `room`, as Ana gets them: the name, and what is in it.
    fn files(&mut self, room: &str) -> Vec<(String, Vec<u8>)> {
        let (read, _) = service_cli::read_keeping(&self.store, room, 0, WAIT).unwrap();
        let cursors: Vec<u64> = read.page.rows.iter().map(|row| row.message).collect();
        self.away(|rooms| {
            let of = |cursor: &u64| rooms.attachments(room, *cursor);
            let attached: Vec<_> = cursors.iter().flat_map(of).collect();
            attached.iter().map(|file| (file.name.clone(), rooms.download(ANA, &file.file, 0, file.size as usize).unwrap())).collect()
        })
    }
}

/// A mail server's connection.
struct Sending {
    from: BufReader<TcpStream>,
}

impl Sending {
    fn to(address: SocketAddr) -> Self {
        let stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        let mut sending = Self { from: BufReader::new(stream) };
        assert_eq!(sending.answer(), 220);
        sending
    }

    /// The number of the next answer.
    fn answer(&mut self) -> u16 {
        loop {
            let mut line = String::new();
            self.from.read_line(&mut line).unwrap();
            if line.as_bytes()[3] == b' ' {
                return line[..3].parse().unwrap();
            }
        }
    }

    fn ask(&mut self, command: &str) -> u16 {
        self.from.get_mut().write_all(format!("{command}\r\n").as_bytes()).unwrap();
        self.answer()
    }

    /// Bring `mail` for `to`: the number of the answer that ended it.
    fn bring(&mut self, to: &str, mail: &str) -> u16 {
        assert_eq!(self.ask("MAIL FROM:<bounces@example.com> SIZE=100"), 250);
        let taken = self.ask(&format!("RCPT TO:<{to}>"));
        if taken != 250 {
            assert_eq!(self.ask("RSET"), 250);
            return taken;
        }
        assert_eq!(self.ask("DATA"), 354);
        self.ask(&format!("{}\r\n.", mail.replace('\n', "\r\n")))
    }
}

fn mail(from: &str, id: &str, text: &str) -> String {
    format!("From: {from}\nTo: alerts@example.com\nSubject: Disk\nMessage-ID: <{id}@example.org>\n\n{text}")
}

const FILES: &str = "From: Jo <jo@example.org>\nSubject: Menu\nMessage-ID: <files@example.org>\nContent-Type: multipart/mixed; boundary=b\n\n--b\n\n\
    Look\n--b\nContent-Type: text/csv; name=menu.csv\nContent-Transfer-Encoding: base64\n\nYSxi\n--b\nContent-Type: image/png; name=soup.png\n\nPNG\n--b--";

#[test]
fn a_mail_is_posted_in_the_room_of_its_address_with_its_files() {
    let mut fixture = Fixture::new("sent");
    fixture.add("alerts", HOURS, &["@example.org"]);
    fixture.add("menu", LUNCH, &["jo@example.org"]);
    let (at, notes) = fixture.listen();
    let mut sending = Sending::to(at);
    assert_eq!(sending.ask("EHLO mail.example.com"), 250);
    assert_eq!(sending.bring("Alerts@example.com", &mail("Bo <Bo@Example.org>", "1", "almost full\n..")), 250);
    assert!(matches!(notes.recv_timeout(WAIT).unwrap(), Note::Used(name, Ok(_)) if name == "alerts"));
    assert_eq!(sending.bring("menu@example.com", FILES), 250);
    assert_eq!(fixture.texts(HOURS), ["**Disk**\nFrom Bo <bo@example.org>\n\nalmost full\n."]);
    assert_eq!(fixture.texts(LUNCH), ["**Menu**\nFrom Jo <jo@example.org>\n\nLook"]);
    // The answer was lost, so the mail server brings it again; and one mail for two addresses is in both rooms.
    assert_eq!(sending.bring("menu@example.com", FILES), 250);
    assert_eq!(sending.bring("alerts@example.com", FILES), 250);
    assert_eq!((fixture.texts(LUNCH).len(), fixture.texts(HOURS).len()), (1, 2));
    assert_eq!(sending.ask("QUIT"), 221);
    let files = vec![("menu.csv".to_owned(), b"a,b".to_vec()), ("soup.png".to_owned(), b"PNG".to_vec())];
    assert_eq!((fixture.files(LUNCH), fixture.files(HOURS)), (files.clone(), files));
}

#[test]
fn only_a_named_sender_and_an_address_that_was_made_are_taken() {
    let fixture = Fixture::new("who");
    fixture.add("alerts", HOURS, &["jo@example.org", "@example.net"]);
    let (at, notes) = fixture.listen();
    let mut sending = Sending::to(at);
    for from in [
        "bo@example.org",
        "jo@example.com",
        "jo@example.org, bo@example.org",
        "\"jo@example.org\" <bo@example.com>",
        &format!("x@y.{}", "example.net"),
        "Jo",
    ] {
        assert_eq!(sending.bring("alerts@example.com", &mail(from, "1", "hello")), 550, "{from}");
        assert!(matches!(notes.recv_timeout(WAIT).unwrap(), Note::Used(name, Err(_)) if name == "alerts"));
    }
    for to in ["other@example.com", "alerts2@example.com", "", "@example.com"] {
        assert_eq!(sending.bring(to, &mail("jo@example.org", "1", "hello")), 550, "{to}");
    }
    assert_eq!(fixture.texts(HOURS), [""; 0]);
    for from in ["jo@example.org", "Anybody <any@example.net>"] {
        assert_eq!(sending.bring("alerts@example.com", &mail(from, from, "hello")), 250, "{from}");
    }
    service_mail::remove(&fixture.store, "Alerts").unwrap();
    assert_eq!(sending.bring("alerts@example.com", &mail("jo@example.org", "9", "again")), 550, "removed while it is listened for");
    assert_eq!(fixture.texts(HOURS).len(), 2);
}

#[test]
fn a_mail_is_taken_only_once_it_is_posted() {
    let mut fixture = Fixture::new("away");
    fixture.add("alerts", HOURS, &["jo@example.org"]);
    fixture.add("nowhere", "no-such-room", &["jo@example.org"]);
    let (at, _notes) = fixture.listen();
    let mut sending = Sending::to(at);
    let one = mail("jo@example.org", "1", "hello");
    assert_eq!(sending.bring("nowhere@example.com", &one), 550, "sending it again would not help");
    fixture.serving = None;
    assert_eq!(sending.bring("alerts@example.com", &one), 451, "the mail server keeps it and brings it again");
    fixture.away(|_| ());
    assert_eq!(sending.bring("alerts@example.com", &one), 250);
    // Another mail with the same Message-ID is the same mail.
    assert_eq!(sending.bring("alerts@example.com", &mail("jo@example.org", "1", "other words")), 250);
    assert_eq!(fixture.texts(HOURS).len(), 1);
}

#[test]
fn a_file_the_server_has_no_room_for_is_left_out_and_the_message_says_so() {
    let mut fixture = Fixture::new("room");
    fixture.add("alerts", HOURS, &["jo@example.org"]);
    let all_it_may = StoredFile { room: HOURS.into(), uploader: HELPER.into(), sha256: [7; 32], size: DEFAULT_QUOTA, name: "x".into(), image: None };
    fixture.away(|rooms| rooms.record_file([7; 16], all_it_may).unwrap());
    let (at, _notes) = fixture.listen();
    assert_eq!(Sending::to(at).bring("alerts@example.com", FILES), 250);
    let texts = fixture.texts(HOURS);
    assert!(texts[0].ends_with("Look\n\n2 attached files were not added."), "{texts:?}");
    assert_eq!(fixture.files(HOURS), []);
}

#[test]
fn the_commands_are_kept_to_their_order_and_size() {
    let fixture = Fixture::new("order");
    fixture.add("alerts", HOURS, &["jo@example.org"]);
    let (at, _notes) = fixture.listen();
    let mut sending = Sending::to(at);
    for (command, answer) in [
        ("HELO x", 250),
        ("DATA", 503),
        ("RCPT TO:<alerts@example.com>", 503),
        ("STARTTLS", 502),
        ("", 502),
        (&format!("mail from:<> size={}", MAX_MAIL + 1), 552),
        ("mail from:<>", 250),
        ("MAIL FROM:<>", 503),
        ("DATA", 503),
        ("rcpt to:alerts@example.com", 250),
        ("RCPT TO:<alerts@example.com>", 452),
        ("NOOP", 250),
        ("EHLO x", 250),
        ("DATA", 503),
    ] {
        assert_eq!(sending.ask(command), answer, "{command}");
    }
    // Several at once, as a mail server that saves time sends them; and the end of a mail that is not one ends nothing.
    let at_once = "MAIL FROM:<>\r\nRCPT TO:<alerts@example.com>\r\nDATA\r\n";
    let hidden = "From: jo@example.org\r\n\r\none\n.\nMAIL FROM:<>\n\r\n.\r\nNOOP\r\n";
    sending.from.get_mut().write_all(format!("{at_once}{hidden}").as_bytes()).unwrap();
    assert_eq!([(); 5].map(|()| sending.answer()), [250, 250, 354, 250, 250]);
    assert_eq!(fixture.texts(HOURS).len(), 1);
    // One that sends nothing holds up nobody, and one that sends nonsense is sent away.
    let quiet = Sending::to(at);
    let mut closed = Sending::to(at);
    let last = (0..100).map(|_| closed.ask("what")).find(|answer| *answer != 502);
    assert_eq!(last, Some(421));
    assert_eq!(closed.from.read(&mut [0; 8]).unwrap_or(0), 0);
    let mut long = Sending::to(at);
    let _ = long.from.get_mut().write_all(&[b'x'; 10_000]);
    assert_eq!(long.from.read(&mut [0; 8]).unwrap_or(0), 0);
    // However many came and went, there is a place for the next: soon, when the last ones are only just gone.
    drop(quiet);
    for _ in 0..12 {
        let until = Instant::now() + WAIT;
        let greeted = || {
            let mut line = String::new();
            BufReader::new(TcpStream::connect(at).unwrap()).read_line(&mut line).is_ok_and(|_| line.starts_with("220"))
        };
        while !greeted() {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn addresses_are_kept_by_name_and_only_named_servers_may_connect() {
    let fixture = Fixture::new("kept");
    let add = |name: &str, room: &str, senders: &[&str]| {
        let senders: Vec<String> = senders.iter().map(|sender| (*sender).to_owned()).collect();
        service_mail::add(&fixture.store, name, room, &senders)
    };
    let all = ["@example.org"];
    assert_eq!(add("Team.Alerts", HOURS, &["Jo@Example.org"]), Ok(()));
    let made = Mailbox { name: "team.alerts".to_owned(), room: HOURS.to_owned(), senders: vec!["jo@example.org".to_owned()] };
    assert_eq!(service_mail::list(&fixture.store), Ok(vec![made]));
    assert_eq!(add("team.alerts", LUNCH, &all), Err(MailError::Taken));
    for name in ["", "a b", "a@b", "ä", &"a".repeat(65)] {
        assert_eq!(add(name, HOURS, &all), Err(MailError::BadName), "{name}");
    }
    assert_eq!(add("a", "", &all), Err(MailError::BadRoom));
    for senders in [&[][..], &["jo"], &["jo@"], &["a@b@c"], &["jo @example.org"]] {
        assert_eq!(add("a", HOURS, senders), Err(MailError::BadSender), "{senders:?}");
    }
    for n in 1..MAX_ADDRESSES {
        assert_eq!(add(&format!("a{n}"), HOURS, &all), Ok(()));
    }
    assert_eq!(add("one-more", HOURS, &all), Err(MailError::TooMany));
    assert_eq!(service_mail::remove(&fixture.store, "nobody"), Err(MailError::NoneOfThatName));
    let everywhere = "0.0.0.0:0".parse().unwrap();
    assert_eq!(service_mail::listen(everywhere, &[]).unwrap_err(), MailError::NotLocal);
    assert!(service_mail::listen(everywhere, &["192.0.2.25".parse().unwrap()]).is_ok());
}
