//! The media server restarts while nobody is joining. The chat server keeps one control connection open between
//! joins; the next person to join must not be turned away because that connection ended in the meantime.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft_media::{config, intake, serve};
use crewcraft_media_auth::Issuer;
use crewcraft_media_server::control::{ControlListener, tls_config};
use crewcraft_proto::media_control::REFUSED_WRONG_CALL;
use crewcraft_server::device_session::{MediaRelay, RelayRefusal};
use crewcraft_server::media_link;
use crewcraft_server_core::durable::DurableServer;

const MEDIA: &str = "media.example.org";

fn now_ms() -> u64 {
    u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap()
}

struct Scratch(PathBuf);

impl Scratch {
    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        std::fs::write(&path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A media server, running until it is dropped.
struct Media {
    control: SocketAddr,
    stop: Arc<AtomicBool>,
    threads: Option<(ControlListener, JoinHandle<()>)>,
}

impl Media {
    /// With its control port at `control`; port 0 lets the system pick one.
    fn start(files: &Scratch, control: SocketAddr) -> Media {
        files.write(
            "media/media.toml",
            &format!("[media]\nserver-name = \"{MEDIA}\"\nlisten = \"127.0.0.1:0\"\nchat-server-key = \"chat-server.key\"\n\n[control]\nlisten = \"{control}\"\ncertificate = \"media.pem\"\nkey = \"media-key.pem\"\nchat-server-ca = \"chat-ca.pem\"\n"),
        );
        let dir = files.0.join("media");
        let loaded = config::load(&dir.join("media.toml")).unwrap();
        let settings = loaded.settings.control.clone().unwrap();
        let (socket, server) = serve::bind(&loaded).unwrap();
        let (handle, mut requests) = intake::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let listener = ControlListener::start(settings.listen, tls_config(&dir, &settings).unwrap(), handle, stop.clone()).unwrap();
        let flag = stop.clone();
        let serving = std::thread::spawn(move || {
            let _ = serve::run(&socket, server, &mut requests, &flag);
        });
        Media { control: listener.local_addr(), stop, threads: Some((listener, serving)) }
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some((listener, serving)) = self.threads.take() {
            listener.join();
            let _ = serving.join();
            // Its open connections end within a tick; a process that stops ends them at once.
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

#[test]
fn the_first_to_join_after_a_restart_gets_through() {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let files = Scratch(std::env::temp_dir().join(format!("crewcraft-media-restarts-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(files.0.join("chat")).unwrap();
    media_link::issue_link(&files.0.join("chat"), &files.0.join("media"), MEDIA, now_ms()).unwrap();
    let key = Issuer::generate().unwrap();
    let issuer = Issuer::from_pkcs8(&key).unwrap();
    std::fs::write(files.0.join("chat/media.key"), &key).unwrap();
    files.write("chat/media.key.pub", "");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(files.0.join("chat/media.key"), std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let public: String = issuer.public_key().iter().map(|b| format!("{b:02x}")).collect();
    files.write("media/chat-server.key", &format!("{public}\n"));

    let media = Media::start(&files, "127.0.0.1:0".parse().unwrap());
    let control = media.control;
    files.write(
        "chat/media.toml",
        &format!("[media]\nserver-name = \"{MEDIA}\"\naddress = \"127.0.0.1:3478\"\ncontrol = \"{control}\"\nkey = \"media.key\"\nca-bundle = \"media-ca.pem\"\nclient-certificate = \"media-client.pem\"\nclient-key = \"media-client-key.pem\"\n"),
    );
    let (_, link) = media_link::load(&files.0.join("chat")).unwrap().unwrap();
    let relay = link.relay();
    let rooms = Mutex::new(DurableServer::open(&files.0.join("chat/rooms.journal")).unwrap());
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| link.run(&|| done.load(Ordering::Acquire), &rooms, &now_ms));
        // An offer for another call than its credential is for: only the media server itself refuses it that way, so
        // the refusal shows that the offer reached it.
        let offer = "v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\n";
        let join = || relay.join(2, &issuer.issue(1, "room", "ana@example.org", 1, MEDIA, now_ms()).unwrap(), offer);
        let first = join();
        drop(media);
        let _media = Media::start(&files, control);
        let after = join();
        done.store(true, Ordering::Release);
        assert_eq!(first, Err(RelayRefusal::Refused(REFUSED_WRONG_CALL)));
        assert_eq!(after, Err(RelayRefusal::Refused(REFUSED_WRONG_CALL)));
    });
}
