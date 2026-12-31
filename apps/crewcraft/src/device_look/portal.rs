//! How a Linux desktop is set to show programs, from the desktop portal on the session bus
//! (`org.freedesktop.portal.Settings`).
//!
//! Owns: the one question and what the answer means. Called by `device_look.rs`, on a thread that may wait. A desktop
//! without a portal, or whose portal does not say, refuses the question: that is an error here, and nothing changes.

use std::collections::HashMap;

use crewcraft_desktop_ui::appearance::Device;
use zbus::blocking::Connection;
use zbus::zvariant::OwnedValue;

const NAME: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";

/// What every desktop may say.
const ANY: &str = "org.freedesktop.appearance";
/// What GNOME says, and the desktops that keep their settings where it does.
const GNOME: &str = "org.gnome.desktop.interface";
const GNOME_ACCESS: &str = "org.gnome.desktop.a11y.interface";

/// `scaled`: the window already is as large as its text is set to.
pub(super) fn ask(bus: &Connection, scaled: bool) -> zbus::Result<Device> {
    let answer = bus.call_method(Some(NAME), PATH, Some(SETTINGS), "ReadAll", &(vec![ANY, GNOME, GNOME_ACCESS],))?;
    let all: HashMap<String, HashMap<String, OwnedValue>> = answer.body().deserialize()?;
    let value = |group: &str, key: &str| all.get(group)?.get(key);
    let one = |key| value(ANY, key).and_then(|value| u32::try_from(value).ok()) == Some(1);
    let is = |group, key, wanted| value(group, key).and_then(|value| bool::try_from(value).ok()) == Some(wanted);
    // GNOME also says 1.0 when nobody chose a size: then an organization's size counts.
    let text = || value(GNOME, "text-scaling-factor").and_then(|value| f64::try_from(value).ok()).filter(|times| times.is_finite() && *times != 1.0);
    Ok(Device {
        text_size: if scaled { None } else { text().map(|times| (times * 100.0).round() as u16) },
        high_contrast: one("contrast") || is(GNOME_ACCESS, "high-contrast", true),
        less_motion: one("reduced-motion") || is(GNOME, "enable-animations", false),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use zbus::blocking::{MessageIterator, connection::Builder};
    use zbus::zvariant::Value;

    use super::*;

    type Said = Vec<(&'static str, &'static str, Value<'static>)>;

    /// What the app makes of a desktop that says this.
    fn asked(said: Said, scaled: bool) -> Device {
        let (a, b) = UnixStream::pair().unwrap();
        let guid = zbus::Guid::generate();
        let serving = std::thread::spawn(move || Builder::async_io_unix_stream(a).server(guid).unwrap().p2p().build().unwrap());
        let app = Builder::async_io_unix_stream(b).p2p().method_timeout(Duration::from_secs(10)).build().unwrap();
        let desktop = serving.join().unwrap();
        // Listening starts here: what comes before anybody listens is lost.
        let calls = MessageIterator::from(&desktop);
        std::thread::spawn(move || {
            for message in calls {
                let message = message.unwrap();
                let header = message.header();
                if header.member().is_none_or(|member| member.as_str() != "ReadAll") {
                    continue;
                }
                let (groups,): (Vec<String>,) = message.body().deserialize().unwrap();
                let mut all: HashMap<&str, HashMap<&str, &Value<'_>>> = HashMap::new();
                for (group, key, value) in said.iter().filter(|(group, ..)| groups.iter().any(|asked| asked == group)) {
                    all.entry(group).or_default().insert(key, value);
                }
                desktop.reply(&header, &all).unwrap();
            }
        });
        ask(&app, scaled).unwrap()
    }

    /// The groups, keys and types as xdg-desktop-portal-gtk gives them.
    #[test]
    fn gnomes_settings_count() {
        let set = || {
            vec![
                (GNOME, "text-scaling-factor", Value::from(1.25)),
                (GNOME, "enable-animations", Value::from(false)),
                (GNOME_ACCESS, "high-contrast", Value::from(true)),
                (ANY, "color-scheme", Value::from(0_u32)),
            ]
        };
        assert_eq!(asked(set(), false), Device { text_size: Some(125), high_contrast: true, less_motion: true });
        assert_eq!(asked(set(), true).text_size, None, "a window that is larger already does not grow twice");
        let usual = vec![
            (GNOME, "text-scaling-factor", Value::from(1.0)),
            (GNOME, "enable-animations", Value::from(true)),
            (GNOME_ACCESS, "high-contrast", Value::from(false)),
        ];
        assert_eq!(asked(usual, false), Device::default(), "the usual size is nobody's choice");
    }

    /// The portal's own keys: 1 asks for it, 0 and what is not known do not.
    #[test]
    fn what_any_desktop_may_say_counts() {
        for (said, wanted) in [(0_u32, false), (1, true), (2, false)] {
            let device = asked(vec![(ANY, "contrast", Value::from(said))], false);
            assert_eq!((device.high_contrast, device.less_motion), (wanted, false));
            let device = asked(vec![(ANY, "reduced-motion", Value::from(said))], false);
            assert_eq!((device.high_contrast, device.less_motion), (false, wanted));
        }
    }

    /// A desktop that says nothing, or something of another kind, is an ordinary one.
    #[test]
    fn what_is_not_said_changes_nothing() {
        assert_eq!(asked(vec![], false), Device::default());
        let odd = vec![
            (GNOME, "text-scaling-factor", Value::from("large")),
            (GNOME, "enable-animations", Value::from(0_u32)),
            (ANY, "contrast", Value::from(true)),
        ];
        assert_eq!(asked(odd, false), Device::default());
        assert_eq!(asked(vec![(GNOME, "text-scaling-factor", Value::from(f64::NAN))], false), Device::default());
    }
}
