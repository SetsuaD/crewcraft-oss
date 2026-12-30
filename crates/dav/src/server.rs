//! Listening, and one thread for each connection.

use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::asides::{Spooled, new_file};
use crate::http::{Answer, Body, Head, read_head};
use crate::paths::names;
use crate::peer::is_ours;
use crate::site::{Came, METHODS, Site};
use crate::tree::Tree;
use crate::xml::MAX_XML;

/// The most connections at once.
const MAX_CONNECTIONS: usize = 64;
/// How long a connection may say nothing.
const QUIET: Duration = Duration::from_secs(60);
/// How much of a body nobody wants is read, so that the answer arrives.
const MAX_UNREAD: u64 = 8 * 1024 * 1024;

/// It runs until it is dropped. Whatever is being done for a program then is finished first, or fails.
pub struct Server {
    shared: Arc<Shared>,
    listener: Option<JoinHandle<()>>,
}

struct Shared {
    at: SocketAddr,
    top: String,
    folder: PathBuf,
    most: u64,
    site: Mutex<Site>,
    stops: AtomicBool,
    /// The oldest first.
    open: Mutex<Vec<Open>>,
}

struct Open {
    number: u64,
    stream: TcpStream,
    /// Whether it waits for another request.
    waits: Arc<AtomicBool>,
}

fn locked<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Server {
    /// Show `tree` at an address of this computer. No file may have more than `most` bytes. `folder` is where files are
    /// kept meanwhile; it is made, must not be there yet, and is removed with the server.
    pub fn start(tree: Box<dyn Tree>, folder: &Path, most: u64) -> io::Result<Self> {
        let make = fs::DirBuilder::new();
        #[cfg(unix)]
        let make = {
            let mut make = make;
            std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
            make
        };
        make.create(folder)?;
        let begin = || {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            Ok::<_, io::Error>((listener.local_addr()?, listener, crate::secret()?))
        };
        let (at, listener, top) = begin().inspect_err(|_| {
            let _ = fs::remove_dir(folder);
        })?;
        let site = Mutex::new(Site::new(tree, at.to_string(), top.clone(), folder.to_owned()));
        let shared = Arc::new(Shared { at, top, folder: folder.to_owned(), most, site, stops: AtomicBool::new(false), open: Mutex::new(Vec::new()) });
        let of_thread = Arc::clone(&shared);
        let listener = std::thread::Builder::new().name("dav".to_owned()).spawn(move || of_thread.listen(&listener))?;
        Ok(Self { shared, listener: Some(listener) })
    }

    /// Where it is: `http://127.0.0.1:<port>/<secret>/`. Whoever has this can do everything here.
    #[must_use]
    pub fn address(&self) -> String {
        format!("http://{}/{}/", self.shared.at, self.shared.top)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stops.store(true, Ordering::SeqCst);
        // It waits for a connection.
        let _ = TcpStream::connect_timeout(&self.shared.at, Duration::from_secs(1));
        for open in locked(&self.shared.open).drain(..) {
            let _ = open.stream.shutdown(std::net::Shutdown::Both);
        }
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
        let _ = fs::remove_dir_all(&self.shared.folder);
    }
}

impl Shared {
    fn listen(self: &Arc<Self>, listener: &TcpListener) {
        for (number, stream) in (0u64..).zip(listener.incoming()) {
            if self.stops.load(Ordering::SeqCst) {
                return;
            }
            let Ok(stream) = stream else {
                // Such as no more files open: not again at once.
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            let Ok(other) = stream.try_clone() else { continue };
            let waits = Arc::new(AtomicBool::new(false));
            {
                let mut open = locked(&self.open);
                if open.len() >= MAX_CONNECTIONS {
                    // Windows makes one for each request and leaves it open: the oldest that nobody uses goes.
                    let Some(at) = open.iter().position(|open| open.waits.load(Ordering::SeqCst)) else { continue };
                    let _ = open.remove(at).stream.shutdown(std::net::Shutdown::Both);
                }
                open.push(Open { number, stream: other, waits: Arc::clone(&waits) });
            }
            let shared = Arc::clone(self);
            let started = std::thread::Builder::new().name("dav connection".to_owned()).spawn(move || {
                let _ = shared.serve(&stream, &waits);
                let _ = stream.shutdown(std::net::Shutdown::Both);
                locked(&shared.open).retain(|open| open.number != number);
            });
            if started.is_err() {
                locked(&self.open).retain(|open| open.number != number);
            }
        }
    }

    fn serve(&self, stream: &TcpStream, waits: &AtomicBool) -> io::Result<()> {
        if !is_ours(stream) {
            return Ok(());
        }
        stream.set_read_timeout(Some(QUIET))?;
        stream.set_write_timeout(Some(QUIET))?;
        stream.set_nodelay(true)?;
        let (mut from, mut to) = (BufReader::new(stream), BufWriter::new(stream));
        while !self.stops.load(Ordering::SeqCst) {
            let head = read_head(&mut from)?;
            waits.store(false, Ordering::SeqCst);
            let head = match head {
                Ok(Some(head)) => head,
                Ok(None) => return Ok(()),
                Err(bad) => return Answer::only(bad.0).write(&mut to, false, true),
            };
            let (answer, unread) = match Body::of(&head, &mut from) {
                Ok(mut body) => {
                    if head.header("Expect").is_some_and(|value| value.eq_ignore_ascii_case("100-continue")) {
                        to.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
                        to.flush()?;
                    }
                    let answer = self.answer(&head, &mut body)?;
                    let unread = !body.is_over() && {
                        io::copy(&mut body.by_ref().take(MAX_UNREAD), &mut io::sink())?;
                        !body.is_over()
                    };
                    (answer, unread)
                }
                Err(bad) => (Answer::only(bad.0), true),
            };
            let keeps = head.keeps && !unread;
            answer.write(&mut to, keeps, head.method != "HEAD")?;
            if !keeps {
                return Ok(());
            }
            waits.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    fn answer(&self, head: &Head, body: &mut Body<'_, impl BufRead>) -> io::Result<Answer> {
        // A browser says for which page it asks; no program that opens files does.
        if head.header("Host") != Some(self.at.to_string().as_str()) || head.has("Origin") || head.has("Sec-Fetch-") {
            return Ok(Answer::only(403));
        }
        if head.method == "OPTIONS" {
            // Windows asks for this at the top, whatever the address.
            let answer = Answer::only(200).with("DAV", "1, 2".to_owned()).with("MS-Author-Via", "DAV".to_owned());
            return Ok(answer.with("Allow", METHODS.to_owned()));
        }
        let absolute = format!("http://{}", self.at);
        let target = head.target.strip_prefix(&absolute).unwrap_or(&head.target);
        let Some(names) = names(target).filter(|_| target.starts_with('/')) else { return Ok(Answer::only(400)) };
        let Some((_, path)) = names.split_first().filter(|(top, _)| is_same(top, &self.top)) else { return Ok(Answer::only(404)) };
        let came = if head.method == "PUT" {
            match self.spooled(body)? {
                Ok(file) => Came::File(file),
                Err(status) => return Ok(Answer::only(status)),
            }
        } else {
            let mut text = Vec::new();
            body.by_ref().take(MAX_XML + 1).read_to_end(&mut text)?;
            if text.len() as u64 > MAX_XML {
                return Ok(Answer::only(413));
            }
            let Ok(text) = String::from_utf8(text) else { return Ok(Answer::only(400)) };
            Came::Text(text)
        };
        Ok(locked(&self.site).answer(head, path, came))
    }

    /// The body as a file of this computer; a status when it is too large or cannot be kept.
    fn spooled(&self, body: &mut Body<'_, impl BufRead>) -> io::Result<Result<Option<Spooled>, u16>> {
        if body.length().is_some_and(|length| length > self.most) {
            return Ok(Err(413));
        }
        let mut file = Spooled { at: new_file(&self.folder)?, size: 0 };
        let Ok(mut to) = fs::File::create_new(&file.at) else { return Ok(Err(507)) };
        let mut part = vec![0u8; 64 * 1024];
        loop {
            // A connection that breaks off gives an error here: half a file is never taken for a whole one.
            let read = body.read(&mut part)?;
            if read == 0 {
                break;
            }
            file.size += read as u64;
            if file.size > self.most {
                return Ok(Err(413));
            }
            if to.write_all(&part[..read]).is_err() {
                return Ok(Err(507));
            }
        }
        Ok(Ok((file.size > 0).then_some(file)))
    }
}

/// Whether both are the same, in a time that does not tell how far they are.
fn is_same(one: &str, other: &str) -> bool {
    one.len() == other.len() && one.bytes().zip(other.bytes()).fold(0, |all, (a, b)| all | (a ^ b)) == 0
}
