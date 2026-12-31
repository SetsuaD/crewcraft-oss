//! A Linux desktop's file chooser, shown by the desktop portal on the session bus (`org.freedesktop.portal.FileChooser`).
//!
//! Owns: the one call and its answer. Called by `file_chooser.rs`, on a thread that may wait. A desktop without a portal,
//! or whose portal has no chooser, refuses the call: that is an error here, and the app asks for a path instead.
//!
//! The answer names files the app then uploads, so it counts only for the request this app made, whose name holds a
//! random part, and on a bus only from the program that took the request.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use rand_core::{OsRng, RngCore};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::{Asked, Chosen, PICTURES};

const NAME: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const CHOOSER: &str = "org.freedesktop.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.portal.Request";

/// How the portal knows `window`, so the chooser stays in front of it. A Wayland window has no name to give: the
/// chooser is then a window of its own.
pub(super) fn window_name(window: &impl HasWindowHandle) -> String {
    match window.window_handle().map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Xlib(x11)) => format!("x11:{:x}", x11.window),
        Ok(RawWindowHandle::Xcb(x11)) => format!("x11:{:x}", x11.window),
        _ => String::new(),
    }
}

/// Show the chooser and wait until the person is done with it.
pub(super) fn choose(bus: &Connection, over: &str, asked: Asked) -> zbus::Result<Chosen> {
    // The request's name is random, so another program cannot answer it before the portal does.
    let token = format!("crewcraft_{:016x}{:016x}", OsRng.next_u64(), OsRng.next_u64());
    // Listening starts before the call: the answer may come at once.
    let answers = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(REQUEST)?.member("Response")?;
    let answers = if bus.inner().is_bus() { answers.sender(NAME)? } else { answers };
    let answers = MessageIterator::for_match_rule(answers.build(), bus, Some(64))?;
    let mut options = HashMap::from([("handle_token", Value::from(token.as_str())), ("multiple", Value::from(asked.several))]);
    if asked.pictures {
        // A filter is its name and the kinds of file it lets through; 1 says that a kind is a media type.
        let kinds = PICTURES.map(|kind| (1u32, kind)).to_vec();
        options.insert("filters", Value::from(vec![("Pictures", kinds)]));
    }
    let taken = bus.call_method(Some(NAME), PATH, Some(CHOOSER), "OpenFile", &(over, asked.title, options))?;
    let request: OwnedObjectPath = taken.body().deserialize()?;
    let taken = taken.header();
    for answer in answers {
        let answer = answer?;
        let header = answer.header();
        if header.path().is_none_or(|path| path.as_str() != request.as_str()) || header.sender() != taken.sender() {
            continue;
        }
        let (outcome, results): (u32, HashMap<String, OwnedValue>) = answer.body().deserialize()?;
        return Ok(match outcome {
            0 => files(results),
            // 1 for the Cancel button, 2 when it ended another way: GTK's chooser says that for Esc.
            _ => Chosen::Nothing,
        });
    }
    Ok(Chosen::Unavailable)
}

fn files(mut results: HashMap<String, OwnedValue>) -> Chosen {
    let addresses = results.remove("uris").and_then(|uris| Vec::<String>::try_from(uris).ok()).unwrap_or_default();
    let files: Vec<PathBuf> = addresses.iter().filter_map(|address| file(address)).collect();
    if files.is_empty() { Chosen::Unavailable } else { Chosen::Files(files) }
}

/// The file on this computer a `file:` address names.
fn file(address: &str) -> Option<PathBuf> {
    let path = address.strip_prefix("file://")?;
    let path = path.strip_prefix("localhost").unwrap_or(path);
    let path = PathBuf::from(OsString::from_vec(percent_encoding::percent_decode_str(path).collect()));
    path.is_absolute().then_some(path)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use super::*;

    const ATTACH: Asked = Asked { title: "Attach files", several: true, pictures: false };
    const ADD: Asked = Asked { title: "Add a version", several: false, pictures: false };
    const PICTURE: Asked = Asked { title: "Choose a picture", several: false, pictures: true };

    /// A portal at one end of a socket pair. It answers the call with a request named after the app's token, then sends
    /// these answers, each for that request or for another one.
    fn portal(answers: Vec<(bool, u32, Vec<&'static str>)>) -> Connection {
        let (a, b) = UnixStream::pair().unwrap();
        let guid = zbus::Guid::generate();
        let serving =
            std::thread::spawn(move || zbus::blocking::connection::Builder::async_io_unix_stream(a).server(guid).unwrap().p2p().build().unwrap());
        let app = zbus::blocking::connection::Builder::async_io_unix_stream(b).p2p().method_timeout(Duration::from_secs(10)).build().unwrap();
        let desktop = serving.join().unwrap();
        // Listening starts here: what comes before anybody listens is lost.
        let calls = MessageIterator::from(&desktop);
        std::thread::spawn(move || {
            for message in calls {
                let message = message.unwrap();
                let header = message.header();
                if header.member().is_none_or(|member| member.as_str() != "OpenFile") {
                    continue;
                }
                let (over, title, options): (String, String, HashMap<String, OwnedValue>) = message.body().deserialize().unwrap();
                assert_eq!(over, "x11:2a");
                assert_eq!(bool::try_from(options.get("multiple").unwrap()).unwrap(), title == "Attach files", "several files at once");
                let filters =
                    options.get("filters").map(|filters| Vec::<(String, Vec<(u32, String)>)>::try_from(filters.try_clone().unwrap()).unwrap());
                let pictures = vec![("Pictures".to_owned(), ["png", "jpeg", "gif", "webp"].map(|kind| (1, format!("image/{kind}"))).to_vec())];
                assert_eq!(filters, (title == "Choose a picture").then_some(pictures));
                let request = |name: &str| OwnedObjectPath::try_from(format!("{PATH}/request/app/{name}")).unwrap();
                let ours = request(<&str>::try_from(options.get("handle_token").unwrap()).unwrap());
                desktop.reply(&header, &ours).unwrap();
                for (mine, outcome, uris) in &answers {
                    let path = if *mine { ours.clone() } else { request("somebody") };
                    let results = HashMap::from([("uris", Value::from(uris.clone()))]);
                    desktop.emit_signal(None::<&str>, path, REQUEST, "Response", &(outcome, results)).unwrap();
                }
            }
        });
        app
    }

    #[test]
    fn the_chosen_files_are_those_of_this_request() {
        let bus = portal(vec![(false, 0, vec!["file:///etc/other"]), (true, 0, vec!["file:///home/ana/a%20b%C3%A9.txt", "file:///home/ana/c.png"])]);
        let files = vec![PathBuf::from("/home/ana/a bé.txt"), PathBuf::from("/home/ana/c.png")];
        assert_eq!(choose(&bus, "x11:2a", ATTACH).unwrap(), Chosen::Files(files));
    }

    #[test]
    fn closing_the_chooser_is_not_the_same_as_having_none() {
        assert_eq!(choose(&portal(vec![(true, 1, vec![])]), "x11:2a", ADD).unwrap(), Chosen::Nothing);
        assert_eq!(choose(&portal(vec![(true, 2, vec![])]), "x11:2a", PICTURE).unwrap(), Chosen::Nothing, "Esc");
        assert_eq!(choose(&portal(vec![(true, 0, vec!["https://example.org/a"])]), "x11:2a", ADD).unwrap(), Chosen::Unavailable);
    }
}
