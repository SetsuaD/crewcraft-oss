//! T473: a message's link goes to the browser, and one that could not be opened is said with where it goes. Only web
//! addresses are ever handed to the system.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::io;
use std::sync::{Arc, Mutex};

use crewcraft::app::Controller;
use crewcraft::key_vault::MemoryVault;
use crewcraft::loopback::{open_link, phone_browser};
use crewcraft::worker::WorkerConfig;
use crewcraft_desktop_ui::{Action, Update};

#[test]
fn a_link_goes_to_the_browser_or_the_person_is_told_where_it_leads() {
    let join = Box::new(|_: &str| Err("no server here".to_owned()));
    let (mut app, _) = Controller::start_with_vault(None, MemoryVault::new().opener(), join, Arc::new(|| {}), WorkerConfig::default());
    let pages = Arc::new(Mutex::new(Vec::new()));
    let kept = pages.clone();
    app.set_browser(phone_browser(move |page| {
        kept.lock().unwrap().push(page.to_owned());
        if page.ends_with("/none") { Err(io::Error::other("no browser")) } else { Ok(()) }
    }));
    let mut open = |address: &str| app.act(Action::OpenLink { address: address.into() });
    assert_eq!(open("https://example.org/a"), []);
    for refused in ["https://example.org/none", "http://example.org/b"] {
        assert!(matches!(open(refused).as_slice(), [Update::Failed(why)] if why.ends_with(refused)), "{refused}");
    }
    assert_eq!(*pages.lock().unwrap(), ["https://example.org/a", "https://example.org/none"]);
}

#[test]
fn nothing_but_a_web_address_is_handed_to_the_system() {
    for refused in ["file:///etc/passwd", "javascript:alert(1)", "HTTP://example.org/", "http://example.org/a b", "https://example.org/\n", "-a", ""]
    {
        assert_eq!(open_link(refused).unwrap_err().kind(), io::ErrorKind::InvalidInput, "{refused:?}");
    }
}
