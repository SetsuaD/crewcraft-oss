//! System notifications for the desktop app (T348, REQUIREMENTS 2.7 "While a client is open").
//!
//! Owns: showing a notification, replacing it, taking it down, and telling the app that the person chose one.
//! Called by `apps/crewcraft` (`app::DesktopApp`), which hands over what `crewcraft_desktop_ui::Notification` asks
//! for. Calls: on Linux the desktop's notification service (`linux`, `org.freedesktop.Notifications` over `zbus`); on
//! Windows the system's toasts (`windows`, through Microsoft's `windows` bindings). Both are Rust: nothing is
//! compiled from C and no `unsafe` is written here. Other systems have no backend, and `Notifier::poll` says so.
//!
//! Everything asked of the system happens on one thread of this crate's own, so a slow or absent notification
//! service never holds up the window. What the person chose comes back through `Notifier::poll`, after `wake`.
//! A notification that could not be shown is not tried again: the next one is.
//!
//! A key names what a notification is about (the app uses the room). There is one notification a key: showing a key
//! again takes the place of what is up for it.

use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
mod linux;
mod text;
#[cfg(windows)]
mod windows;

/// Called when something waits in `Notifier::poll`, so the app looks (`request_repaint`).
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The app, as the system knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// What people call it ("CrewCraft"): the name on a notification.
    pub name: String,
    /// Windows: the application user model id toasts are sent under. It is registered for the signed-in person, so a
    /// toast carries the app's name without an installer having to say so.
    pub id: String,
    /// Windows: the picture file beside that name. Without one Windows shows a picture of its own.
    pub icon: Option<PathBuf>,
    /// Linux: the name of the app's desktop entry and of its icon, without `.desktop`.
    pub desktop_entry: String,
}

/// What `Notifier::poll` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The person chose the notification for this key.
    Chosen(String),
    /// The system shows no notifications, or one could not be shown, and why. Said once.
    Unavailable(String),
}

enum Ask {
    Show {
        key: String,
        title: String,
        body: String,
    },
    Clear {
        key: String,
    },
    Silent(bool),
    /// Say when everything asked before this has been done.
    Done(mpsc::Sender<()>),
}

/// How a backend says that the person chose the notification for a key.
pub(crate) type Chosen = Arc<dyn Fn(String) + Send + Sync>;

/// One system's notifications.
pub(crate) trait System {
    /// Show `title` and `body` for `key`, in place of what is up for it.
    fn show(&mut self, key: &str, title: &str, body: &str) -> Result<(), String>;
    /// Take down what is up for `key`. Nothing up is not an error.
    fn clear(&mut self, key: &str);
    /// Whether what is shown from now on makes no sound.
    fn silent(&mut self, on: bool);
}

/// The app's notifications. Dropping it ends the thread that asks the system, once what was asked is done; what is
/// up stays until the person or the system clears it, or `clear` and `settle` are called first. (On Linux the thread
/// that listens to the notification service lives as long as the program.)
pub struct Notifier {
    asks: mpsc::Sender<Ask>,
    events: mpsc::Receiver<Event>,
}

impl Notifier {
    /// Start the system's notifications for `app`. This never waits for the system: when it has none, the first
    /// `poll` after `wake` says so and everything asked afterwards is dropped.
    pub fn start(app: App, wake: Wake) -> Self {
        Self::start_with(move |chosen| system(&app, chosen), wake)
    }

    fn start_with(make: impl FnOnce(Chosen) -> Result<Box<dyn System>, String> + Send + 'static, wake: Wake) -> Self {
        let (asks, asked) = mpsc::channel();
        let (events, told) = mpsc::channel();
        let (said, waker) = (events.clone(), wake.clone());
        let (choices, woken) = (events.clone(), wake.clone());
        let chosen: Chosen = Arc::new(move |key| {
            if choices.send(Event::Chosen(key)).is_ok() {
                woken();
            }
        });
        let spawned = std::thread::Builder::new().name("crewcraft-notify".to_owned()).spawn(move || serve(make(chosen), &asked, &events, &wake));
        if let Err(error) = spawned {
            let _ = said.send(Event::Unavailable(format!("no thread for notifications: {error}")));
            waker();
        }
        Self { asks, events: told }
    }

    /// Show `title` and `body` for `key`, in place of what is up for it. Characters a system cannot draw as text
    /// (control characters) become spaces.
    pub fn show(&self, key: &str, title: &str, body: &str) {
        let _ = self.asks.send(Ask::Show { key: key.to_owned(), title: text::plain(title), body: text::plain(body) });
    }

    /// Take down what is up for `key`.
    pub fn clear(&self, key: &str) {
        let _ = self.asks.send(Ask::Clear { key: key.to_owned() });
    }

    /// Whether what is shown from now on makes no sound. At first the system decides.
    pub fn silent(&self, on: bool) {
        let _ = self.asks.send(Ask::Silent(on));
    }

    /// What happened since the last call, oldest first.
    pub fn poll(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    /// Wait until the system has been asked everything so far, but no longer than `within`: for the app's last
    /// `clear`s as it closes. Whether it got that far.
    pub fn settle(&self, within: Duration) -> bool {
        let (done, finished) = mpsc::channel();
        self.asks.send(Ask::Done(done)).is_ok() && finished.recv_timeout(within).is_ok()
    }
}

/// The thread: make the system's notifications, then do what is asked until the `Notifier` is dropped.
fn serve(made: Result<Box<dyn System>, String>, asked: &mpsc::Receiver<Ask>, events: &mpsc::Sender<Event>, wake: &Wake) {
    let say = |reason: String| {
        if events.send(Event::Unavailable(reason)).is_ok() {
            wake();
        }
    };
    let mut system = match made {
        Ok(system) => system,
        Err(reason) => return say(reason),
    };
    let mut said = false;
    for ask in asked {
        match ask {
            Ask::Show { key, title, body } => {
                if let Err(reason) = system.show(&key, &title, &body)
                    && !std::mem::replace(&mut said, true)
                {
                    say(reason);
                }
            }
            Ask::Clear { key } => system.clear(&key),
            Ask::Silent(on) => system.silent(on),
            Ask::Done(done) => {
                let _ = done.send(());
            }
        }
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
fn system(app: &App, chosen: Chosen) -> Result<Box<dyn System>, String> {
    // A service that does not answer is an error after `ANSWER_WITHIN`, not a wait without end.
    let connect = || zbus::blocking::connection::Builder::session().and_then(|builder| builder.method_timeout(linux::ANSWER_WITHIN).build());
    Ok(Box::new(linux::Service::start(Box::new(connect), app, chosen)?))
}

#[cfg(windows)]
fn system(app: &App, chosen: Chosen) -> Result<Box<dyn System>, String> {
    Ok(Box::new(windows::Toasts::start(app, chosen)?))
}

#[cfg(not(any(windows, all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))))]
fn system(_app: &App, _chosen: Chosen) -> Result<Box<dyn System>, String> {
    Err("this build has no system notifications for this operating system yet".to_owned())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A system that writes down what it is asked, fails to show a key named "broken", and has `first` chosen as
    /// soon as it is shown.
    struct Written {
        asked: mpsc::Sender<String>,
        chosen: Chosen,
    }

    impl System for Written {
        fn show(&mut self, key: &str, title: &str, body: &str) -> Result<(), String> {
            let _ = self.asked.send(format!("show {key} | {title} | {body}"));
            if key == "broken" {
                return Err("the service went away".to_owned());
            }
            if key == "first" {
                (self.chosen)(key.to_owned());
            }
            Ok(())
        }

        fn clear(&mut self, key: &str) {
            let _ = self.asked.send(format!("clear {key}"));
        }

        fn silent(&mut self, on: bool) {
            let _ = self.asked.send(format!("silent {on}"));
        }
    }

    fn counting() -> (Wake, Arc<AtomicUsize>) {
        let woken = Arc::new(AtomicUsize::new(0));
        let count = woken.clone();
        let wake: Wake = Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        (wake, woken)
    }

    #[test]
    fn what_is_asked_reaches_the_system_in_order_and_a_choice_comes_back_after_a_wake() {
        let (asked, written) = mpsc::channel();
        let (wake, woken) = counting();
        let notifier = Notifier::start_with(move |chosen| Ok(Box::new(Written { asked, chosen }) as Box<dyn System>), wake);
        notifier.show("first", "Plans", "bo@example.org: two\nlines\u{7}");
        notifier.clear("first");
        notifier.show("broken", "a", "b");
        notifier.show("broken", "a", "b");
        notifier.clear("never shown");

        let wait = Duration::from_secs(10);
        assert!(notifier.settle(wait), "everything asked so far has reached the system");
        let got: Vec<String> = written.try_iter().collect();
        assert_eq!(got.len(), 5, "{got:?}");
        assert_eq!(got[0], "show first | Plans | bo@example.org: two lines ", "control characters are not sent to a system");
        assert_eq!(got[1..], ["clear first", "show broken | a | b", "show broken | a | b", "clear never shown"]);
        // The last thing asked was done, so everything before it has been said.
        let events = notifier.poll();
        assert_eq!(events, [Event::Chosen("first".into()), Event::Unavailable("the service went away".into())], "a failure is said once");
        assert_eq!(woken.load(Ordering::SeqCst), 2, "the app is woken for each thing to read");
    }

    #[test]
    fn a_system_without_notifications_says_so_once_and_asking_it_does_nothing() {
        let (wake, woken) = counting();
        let (done, finished) = mpsc::channel();
        let notifier = Notifier::start_with(
            move |_| {
                let _ = done.send(());
                Err("no notification service".to_owned())
            },
            wake,
        );
        finished.recv_timeout(Duration::from_secs(10)).unwrap();
        // The thread says so and ends; asking afterwards neither blocks nor fails.
        let mut events = Vec::new();
        for _ in 0..200 {
            events.extend(notifier.poll());
            if !events.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(events, [Event::Unavailable("no notification service".into())]);
        assert_eq!(woken.load(Ordering::SeqCst), 1);
        notifier.show("room", "a", "b");
        notifier.clear("room");
        assert!(!notifier.settle(Duration::from_secs(10)), "nothing is there to finish, and that is not waited for");
        assert_eq!(notifier.poll(), []);
    }
}
