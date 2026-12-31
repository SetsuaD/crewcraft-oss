//! Notifications on a Linux desktop: the notification service on the session bus (T348).
//!
//! Owns: the calls to `org.freedesktop.Notifications` (`Notify`, `CloseNotification`), which notification is up for
//! which key, and the thread that hears the service say one was chosen or closed. Called by `lib.rs` on its thread.
//! A desktop without the service gets no notifications and the app works the same.
//!
//! The service is another program, and it can be replaced while the app runs. So it is asked what it can do at each
//! notification: a body is escaped when it reads bodies as markup, and the action is offered only when it has
//! actions. A signal counts only for a notification this app put up, and on a bus only from the program that owns
//! the service's name at that moment, so another program cannot say that one was chosen or closed. When the name
//! changes hands, what was up is forgotten: the new service's numbers are its own.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::Value;

use crate::{App, Chosen, System, text};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// How long the service has to answer a call, before the call is an error.
pub(crate) const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// The action a click on the notification itself invokes.
const DEFAULT_ACTION: &str = "default";

/// By the service's id, the key of each notification that is up.
type Up = Arc<Mutex<HashMap<u32, String>>>;

/// How to reach the service again.
pub(crate) type Connect = Box<dyn FnMut() -> zbus::Result<Connection>>;

pub(crate) struct Service {
    connection: Connection,
    /// What to do when that connection has been cut (`live`).
    connect: Connect,
    app: App,
    chosen: Chosen,
    /// On a bus, the program that owned the service's name at the last notification.
    owner: Option<String>,
    up: Up,
    silent: bool,
}

/// What the service can do: whether it reads a body as markup, and whether a notification can be chosen.
fn able(connection: &Connection) -> zbus::Result<(bool, bool)> {
    let able: Vec<String> = connection.call_method(Some(NAME), PATH, Some(NAME), "GetCapabilities", &())?.body().deserialize()?;
    let has = |what: &str| able.iter().any(|able| able == what);
    Ok((has("body-markup"), has("actions")))
}

/// On a bus, the program that owns the service's name now.
fn owner(connection: &Connection) -> Option<String> {
    if !connection.inner().is_bus() {
        return None;
    }
    let bus = "org.freedesktop.DBus";
    connection.call_method(Some(bus), "/org/freedesktop/DBus", Some(bus), "GetNameOwner", &(NAME,)).and_then(|reply| reply.body().deserialize()).ok()
}

impl Service {
    /// Check that the connection `connect` makes has a notification service, and start hearing what it says.
    pub(crate) fn start(mut connect: Connect, app: &App, chosen: Chosen) -> Result<Self, String> {
        let connection = connect().map_err(|error| format!("no session bus for notifications: {error}"))?;
        able(&connection).map_err(|error| format!("this desktop has no notification service: {error}"))?;
        let up = Up::default();
        listen(&connection, &up, &chosen)?;
        let owner = owner(&connection);
        Ok(Self { connection, connect, app: app.clone(), chosen, owner, up, silent: false })
    }

    /// Connect again if the connection has been cut: the bus was restarted, or another program sent a message that made
    /// zbus stop reading (RUSTSEC-2026-0724).
    fn live(&mut self) -> Result<(), String> {
        if self.connection.is_closed() {
            let connection = (self.connect)().map_err(|error| format!("the connection to the notification service was lost: {error}"))?;
            listen(&connection, &self.up, &self.chosen)?;
            self.connection = connection;
        }
        Ok(())
    }

    /// The service's id of what is up for `key`.
    fn id_of(&self, key: &str) -> Option<u32> {
        let up = self.up.lock().ok()?;
        up.iter().find(|(_, of)| of.as_str() == key).map(|(id, _)| *id)
    }
}

/// Hear what the service says, on a thread of its own, until the connection ends.
fn listen(connection: &Connection, up: &Up, chosen: &Chosen) -> Result<(), String> {
    let said = signals(connection).map_err(|error| format!("the notification service cannot be heard: {error}"))?;
    let (from, up, chosen) = (connection.clone(), up.clone(), chosen.clone());
    let spawned = std::thread::Builder::new().name("crewcraft-notify-signals".to_owned()).spawn(move || hear(said, &from, &up, &chosen));
    spawned.map(|_| ()).map_err(|error| format!("no thread for notifications: {error}"))
}

/// The service's signals. On a bus, the bus delivers only those of the name's owner.
fn signals(connection: &Connection) -> zbus::Result<MessageIterator> {
    let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(NAME)?.path(PATH)?;
    let rule = if connection.inner().is_bus() { rule.sender(NAME)? } else { rule };
    MessageIterator::for_match_rule(rule.build(), connection, Some(64))
}

/// Whether `sender` is the service. A peer-to-peer connection has one other end. On a bus, a program can send a
/// signal straight to this app whatever the match rule says, so the sender must own the service's name now.
fn is_service(connection: &Connection, sender: Option<&str>) -> bool {
    !connection.inner().is_bus() || matches!((owner(connection), sender), (Some(owner), Some(sender)) if owner == sender)
}

/// Until the connection ends: a chosen notification is told to the app, and a closed one is no longer up.
fn hear(said: MessageIterator, connection: &Connection, up: &Up, chosen: &Chosen) {
    for message in said {
        let Ok(message) = message else { return };
        let header = message.header();
        let sender = header.sender().map(|sender| sender.as_str());
        match header.member().map(|member| member.as_str()) {
            Some("ActionInvoked") => {
                let Ok((id, action)) = message.body().deserialize::<(u32, String)>() else { continue };
                let key = up.lock().ok().and_then(|up| up.get(&id).cloned());
                if let Some(key) = key.filter(|_| action == DEFAULT_ACTION && is_service(connection, sender)) {
                    chosen(key);
                }
            }
            Some("NotificationClosed") => {
                let Ok((id, _reason)) = message.body().deserialize::<(u32, u32)>() else { continue };
                let ours = up.lock().is_ok_and(|up| up.contains_key(&id));
                if ours
                    && is_service(connection, sender)
                    && let Ok(mut up) = up.lock()
                {
                    up.remove(&id);
                }
            }
            _ => {}
        }
    }
}

impl System for Service {
    fn show(&mut self, key: &str, title: &str, body: &str) -> Result<(), String> {
        self.live()?;
        let failed = |error: zbus::Error| format!("the notification service did not show a notification: {error}");
        // Another program may have taken the service's place since the last one: what is up was the old one's, and
        // the new one is asked what it does with a body.
        let owner = owner(&self.connection);
        if owner != self.owner {
            self.owner = owner;
            if let Ok(mut up) = self.up.lock() {
                up.clear();
            }
        }
        let (markup, chooses) = able(&self.connection).map_err(failed)?;
        let replaces = self.id_of(key).unwrap_or(0);
        let body = if markup { text::markup(body) } else { body.to_owned() };
        let actions: &[&str] = if chooses { &[DEFAULT_ACTION, "Open"] } else { &[] };
        let hints: HashMap<&str, Value<'_>> = HashMap::from([
            ("desktop-entry", Value::from(self.app.desktop_entry.as_str())),
            ("category", Value::from("im.received")),
            if self.silent { ("suppress-sound", Value::from(true)) } else { ("sound-name", Value::from("message-new-instant")) },
        ]);
        let icon = self.app.desktop_entry.as_str();
        // -1: the service decides how long it stays.
        let asked = (self.app.name.as_str(), replaces, icon, title, body.as_str(), actions, hints, -1i32);
        let id: u32 = self
            .connection
            .call_method(Some(NAME), PATH, Some(NAME), "Notify", &asked)
            .and_then(|reply| reply.body().deserialize())
            .map_err(failed)?;
        if let Ok(mut up) = self.up.lock() {
            up.retain(|_, of| of.as_str() != key);
            up.insert(id, key.to_owned());
        }
        Ok(())
    }

    fn clear(&mut self, key: &str) {
        let Some(id) = self.id_of(key).filter(|_| self.live().is_ok()) else { return };
        let _ = self.connection.call_method(Some(NAME), PATH, Some(NAME), "CloseNotification", &(id,));
        if let Ok(mut up) = self.up.lock() {
            up.remove(&id);
        }
    }

    fn silent(&mut self, on: bool) {
        self.silent = on;
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    use zbus::zvariant::OwnedValue;

    use super::*;
    use crate::Event;

    /// What `Notify` is called with, in the service's order.
    type Notify = (String, u32, String, String, String, Vec<String>, HashMap<String, OwnedValue>, i32);

    #[derive(Debug)]
    enum Call {
        Notify(Box<Notify>, u32),
        Close(u32),
    }

    const WAIT: Duration = Duration::from_secs(10);

    /// A notification service with these capabilities on one end of a socket pair, and the app's end. The service
    /// answers on its own thread and writes down each call; ids count up from 1. It says "body-markup" only while
    /// the returned switch is on, so a test can turn it into a service that reads no markup.
    fn desktop(able: &[&str]) -> (Connection, Connection, mpsc::Receiver<Call>, Arc<AtomicBool>) {
        let (a, b) = UnixStream::pair().unwrap();
        let guid = zbus::Guid::generate();
        let serving =
            std::thread::spawn(move || zbus::blocking::connection::Builder::async_io_unix_stream(a).server(guid).unwrap().p2p().build().unwrap());
        // A test whose service stops answering fails; it does not wait without end.
        let app = zbus::blocking::connection::Builder::async_io_unix_stream(b).p2p().method_timeout(WAIT).build().unwrap();
        let service = serving.join().unwrap();
        let (calls, called) = mpsc::channel();
        let markup = Arc::new(AtomicBool::new(true));
        let reads_markup = markup.clone();
        let able: Vec<String> = able.iter().map(|able| (*able).to_owned()).collect();
        let answering = service.clone();
        let asked = MessageIterator::from(&answering);
        std::thread::spawn(move || {
            let mut last = 0u32;
            for message in asked {
                let Ok(message) = message else { return };
                let header = message.header();
                if header.message_type() != zbus::message::Type::MethodCall {
                    continue;
                }
                match header.member().map(|member| member.as_str()) {
                    Some("GetCapabilities") => {
                        let now: Vec<&String> = able.iter().filter(|able| *able != "body-markup" || reads_markup.load(Ordering::SeqCst)).collect();
                        answering.reply(&header, &now).unwrap();
                    }
                    Some("Notify") => {
                        let asked: Notify = message.body().deserialize().unwrap();
                        let id = if asked.1 == 0 {
                            last += 1;
                            last
                        } else {
                            asked.1
                        };
                        calls.send(Call::Notify(Box::new(asked), id)).unwrap();
                        answering.reply(&header, &id).unwrap();
                    }
                    Some("CloseNotification") => {
                        calls.send(Call::Close(message.body().deserialize::<u32>().unwrap())).unwrap();
                        answering.reply(&header, &()).unwrap();
                    }
                    other => panic!("the app called {other:?}"),
                }
            }
        });
        (service, app, called, markup)
    }

    /// The app's end, made once.
    fn to(app: Connection) -> Connect {
        let mut app = Some(app);
        Box::new(move || app.take().ok_or(zbus::Error::InvalidReply))
    }

    fn app() -> App {
        App { name: "CrewCraft".into(), id: "CrewCraft.Desktop".into(), icon: None, desktop_entry: "crewcraft".into() }
    }

    fn chosen() -> (Chosen, mpsc::Receiver<Event>, Arc<AtomicUsize>) {
        let (events, told) = mpsc::channel();
        let woken = Arc::new(AtomicUsize::new(0));
        let count = woken.clone();
        let chosen: Chosen = Arc::new(move |key| {
            count.fetch_add(1, Ordering::SeqCst);
            events.send(Event::Chosen(key)).unwrap();
        });
        (chosen, told, woken)
    }

    fn notified(called: &mpsc::Receiver<Call>) -> (Notify, u32) {
        match called.recv_timeout(WAIT).unwrap() {
            Call::Notify(asked, id) => (*asked, id),
            other => panic!("expected Notify, got {other:?}"),
        }
    }

    #[test]
    fn a_notification_is_shown_replaced_by_the_next_for_its_key_and_taken_down() {
        let (_service, connection, called, markup) = desktop(&["actions", "body", "body-markup"]);
        let (chosen, _told, _woken) = chosen();
        let mut system = Service::start(to(connection), &app(), chosen).unwrap();

        system.show("plans", "Plans <team>", "bo@example.org: is a < b & <b>bold</b>?").unwrap();
        let (asked, first) = notified(&called);
        assert_eq!((asked.0.as_str(), asked.1, asked.2.as_str()), ("CrewCraft", 0, "crewcraft"), "the app, nothing replaced, its icon");
        assert_eq!(asked.3, "Plans <team>", "a title is never markup");
        assert_eq!(
            asked.4, "bo@example.org: is a &lt; b &amp; &lt;b&gt;bold&lt;/b&gt;?",
            "a body is shown as written by a service that reads markup"
        );
        assert_eq!(asked.5, ["default", "Open"], "a click on it is the default action");
        assert_eq!(String::try_from(asked.6["desktop-entry"].try_clone().unwrap()).unwrap(), "crewcraft");
        assert_eq!(asked.7, -1);
        assert!(asked.6.contains_key("sound-name") && !asked.6.contains_key("suppress-sound"));

        system.silent(true);
        system.show("plans", "Plans", "without a sound").unwrap();
        let (asked, _) = notified(&called);
        assert!(bool::try_from(&asked.6["suppress-sound"]).unwrap() && !asked.6.contains_key("sound-name"));
        system.silent(false);

        system.show("general", "General", "one").unwrap();
        let (asked, other) = notified(&called);
        assert_ne!(other, first);
        assert!(asked.6.contains_key("sound-name"), "sounds are on again");
        system.show("plans", "Plans", "the next one").unwrap();
        let (asked, again) = notified(&called);
        assert_eq!((asked.1, again), (first, first), "the room's notification is replaced, not stacked");

        system.clear("plans");
        assert!(matches!(called.recv_timeout(WAIT).unwrap(), Call::Close(id) if id == first));
        system.clear("plans");
        system.clear("never shown");
        system.show("plans", "Plans", "after it was taken down").unwrap();
        assert_eq!(notified(&called).0.1, 0, "nothing is up for the room to replace, and nothing was closed twice");

        // The service is asked what it does each time: one that reads no markup gets the words as they are.
        markup.store(false, Ordering::SeqCst);
        system.show("general", "General", "a < b").unwrap();
        assert_eq!(notified(&called).0.4, "a < b");
    }

    #[test]
    fn a_chosen_notification_is_told_once_for_its_key_and_only_when_it_is_this_apps() {
        let (service, connection, called, _markup) = desktop(&["actions"]);
        let (chosen, told, woken) = chosen();
        let mut system = Service::start(to(connection), &app(), chosen).unwrap();
        system.show("plans", "Plans", "a < b").unwrap();
        let (asked, plans) = notified(&called);
        assert_eq!(asked.4, "a < b", "a service that does not read markup gets the words as they are");
        system.show("general", "General", "one").unwrap();
        let (_, general) = notified(&called);
        let say = |signal: &str, body: (u32, &str)| service.emit_signal(None::<&str>, PATH, NAME, signal, &body).unwrap();

        // Another button, and a notification that is not this app's, choose nothing.
        say("ActionInvoked", (plans, "dismiss"));
        say("ActionInvoked", (general + 40, DEFAULT_ACTION));
        say("ActionInvoked", (general, DEFAULT_ACTION));
        // Closed by the person or the service, it cannot be chosen, and it is not what the next one replaces.
        service.emit_signal(None::<&str>, PATH, NAME, "NotificationClosed", &(plans, 2u32)).unwrap();
        say("ActionInvoked", (plans, DEFAULT_ACTION));
        say("ActionInvoked", (general, DEFAULT_ACTION));
        system.show("last", "Last", "one").unwrap();
        let (_, last) = notified(&called);
        say("ActionInvoked", (last, DEFAULT_ACTION));

        // Signals are heard in order, so everything before the last choice has been heard.
        let mut all = Vec::new();
        while all.last() != Some(&Event::Chosen("last".into())) {
            all.push(told.recv_timeout(WAIT).unwrap());
        }
        assert_eq!(all, ["general", "general", "last"].map(|key| Event::Chosen(key.into())), "each real choice once, nothing else");
        assert_eq!(woken.load(Ordering::SeqCst), 3);
        system.show("plans", "Plans", "again").unwrap();
        assert_eq!(notified(&called).0.1, 0, "the closed one is not replaced");
    }

    #[test]
    fn a_service_without_actions_is_offered_none_and_a_desktop_without_a_service_is_an_error_in_words() {
        let (_service, connection, called, _markup) = desktop(&["body"]);
        let (chosen, _told, _woken) = self::chosen();
        let mut system = Service::start(to(connection), &app(), chosen).unwrap();
        system.show("plans", "Plans", "one").unwrap();
        assert!(notified(&called).0.5.is_empty());

        // The other end has gone: starting says why instead of waiting.
        let (a, b) = UnixStream::pair().unwrap();
        let guid = zbus::Guid::generate();
        let serving =
            std::thread::spawn(move || zbus::blocking::connection::Builder::async_io_unix_stream(a).server(guid).unwrap().p2p().build().unwrap());
        let connection = zbus::blocking::connection::Builder::async_io_unix_stream(b).p2p().build().unwrap();
        drop(serving.join().unwrap());
        let (chosen, _told, _woken) = self::chosen();
        let Err(reason) = Service::start(to(connection), &app(), chosen).map(|_| ()) else { panic!("there is no service") };
        assert!(reason.starts_with("this desktop has no notification service"), "{reason}");
    }

    #[test]
    fn after_the_connection_was_cut_the_next_notification_makes_a_new_one() {
        let (cut, first, called, _) = desktop(&["actions"]);
        let (service, second, called_again, _) = desktop(&["actions"]);
        let mut ends = vec![second, first.clone()];
        let (chosen, told, _) = chosen();
        let connect: Connect = Box::new(move || ends.pop().ok_or(zbus::Error::InvalidReply));
        let mut system = Service::start(connect, &app(), chosen).unwrap();
        system.show("plans", "Plans", "one").unwrap();
        let (_, id) = notified(&called);

        cut.close().unwrap();
        first.closed();
        system.show("plans", "Plans", "two").unwrap();
        assert_eq!(notified(&called_again).0.1, id, "it replaces the one that is up");
        let action = (id, DEFAULT_ACTION);
        service.emit_signal(None::<&str>, PATH, NAME, "ActionInvoked", &action).unwrap();
        assert_eq!(told.recv_timeout(WAIT).unwrap(), Event::Chosen("plans".into()), "the new connection is heard");

        service.close().unwrap();
        system.connection.closed();
        assert!(system.show("plans", "Plans", "three").is_err(), "nothing to connect to is said");
    }
}
