//! The tray icon: Windows' notification area, the macOS menu bar, and a StatusNotifierItem on Linux desktops.
//!
//! Owns: what the icon says (`TrayStatus`, fed the same `Update`s as the window) and what its menu does
//! (`TrayAction`: open the window, start with the system or not, exit). The status is real: not set up yet, signed out, signed in with the unread
//! total, or the last problem the window showed. Called by: `app::DesktopApp`, which creates the tray once its event
//! loop runs, passes every update through `TrayStatus::observe`, and turns each `TrayAction` into a viewport command.
//! Calls: the `tray-icon` crate on Windows and macOS (its bindings declare the systems' own functions; no C is
//! compiled), and on Linux the StatusNotifierItem and dbusmenu D-Bus interfaces served over `zbus` (pure Rust;
//! the common tray crates there link GTK or carry a licence outside `deny.toml`). A desktop without a tray host
//! (GNOME without its extension) gets no icon, and the window says nothing about it: the app works the same.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::Arc;

use crewcraft_desktop_ui::Update;

/// What the person chose in the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    /// Show and focus the window.
    Open,
    /// Change whether CrewCraft starts when the person signs in to the computer (task T355).
    StartWithSystem,
    /// Quit CrewCraft.
    Exit,
}

/// The menu's check item for starting with the system.
pub const START_WITH_SYSTEM: &str = "Start when I sign in to this computer";

/// Called when a tray event is waiting, so the window polls it (`request_repaint`).
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The longest tooltip Windows shows (`NOTIFYICONDATAW::szTip` holds 128 UTF-16 units, one is the terminator).
pub const TOOLTIP_MAX: usize = 127;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Starting,
    NotEnrolled,
    SignedOut,
    SignedIn(String),
}

/// What the tray shows, from the updates the window gets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayStatus {
    phase: Phase,
    unread: BTreeMap<String, u64>,
    problem: Option<String>,
}

impl TrayStatus {
    /// Take in one update; true when what the tray shows changed.
    pub fn observe(&mut self, update: &Update) -> bool {
        let before = self.clone();
        match update {
            Update::NeedsEnrollment | Update::AuthenticatorSetup { .. } | Update::ExistingAccount => {
                self.phase = Phase::NotEnrolled;
                self.unread.clear();
            }
            Update::Enrolled { .. } | Update::SignedOut => {
                self.phase = Phase::SignedOut;
                self.unread.clear();
            }
            Update::SignedIn { email, .. } => {
                self.phase = Phase::SignedIn(email.clone());
                self.problem = None;
            }
            Update::Unread { room, unread } => {
                self.unread.insert(room.clone(), u64::from(*unread));
            }
            Update::ReadState { room, unread } => {
                self.unread.insert(room.clone(), *unread);
            }
            Update::Failed(message) => self.problem = Some(message.clone()),
            _ => {}
        }
        *self != before
    }

    /// Unread messages over every room.
    pub fn unread(&self) -> u64 {
        self.unread.values().fold(0u64, |sum, n| sum.saturating_add(*n))
    }

    /// Unread messages or a problem: the icon asks for attention (Linux `NeedsAttention`).
    pub fn needs_attention(&self) -> bool {
        self.problem.is_some() || self.unread() > 0
    }

    /// The tooltip: at most `TOOLTIP_MAX` characters.
    pub fn tooltip(&self) -> String {
        let mut text = match &self.phase {
            Phase::Starting => "CrewCraft: starting".to_owned(),
            Phase::NotEnrolled => "CrewCraft: not set up yet".to_owned(),
            Phase::SignedOut => "CrewCraft: signed out".to_owned(),
            Phase::SignedIn(email) => format!("CrewCraft: signed in as {email}"),
        };
        match self.unread() {
            0 => {}
            1 => text.push_str(" · 1 unread"),
            n => text.push_str(&format!(" · {n} unread")),
        }
        if let Some(problem) = &self.problem {
            text.push_str(" · ");
            text.push_str(problem);
        }
        shorten(&text, TOOLTIP_MAX)
    }
}

/// `text` cut to at most `max` characters, ending in an ellipsis when cut.
fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// The app icon as `size`×`size` RGBA, averaged down from the bundled PNG; `None` if it cannot be decoded.
pub fn icon_rgba(size: u32) -> Option<Vec<u8>> {
    let decoder = png::Decoder::new(Cursor::new(&include_bytes!("../../../assets/icon/crewcraft.png")[..]));
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buffer).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    downscale(&buffer[..info.buffer_size()], info.width, info.height, size)
}

/// Box filter from `width`×`height` RGBA to `size`×`size`, colour weighted by alpha (so transparent edges do not
/// darken the icon). `None` when the source is smaller than the target or the buffer does not match its size.
pub fn downscale(rgba: &[u8], width: u32, height: u32, size: u32) -> Option<Vec<u8>> {
    let (w, h, s) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?, usize::try_from(size).ok()?);
    if s == 0 || w < s || h < s || rgba.len() != w.checked_mul(h)?.checked_mul(4)? {
        return None;
    }
    let mut out = vec![0u8; s * s * 4];
    for ty in 0..s {
        for tx in 0..s {
            let (x0, x1) = (tx * w / s, ((tx + 1) * w / s).max(tx * w / s + 1));
            let (y0, y1) = (ty * h / s, ((ty + 1) * h / s).max(ty * h / s + 1));
            let (mut r, mut g, mut b, mut a, mut n) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = (y * w + x) * 4;
                    let alpha = u64::from(rgba[p + 3]);
                    r += u64::from(rgba[p]) * alpha;
                    g += u64::from(rgba[p + 1]) * alpha;
                    b += u64::from(rgba[p + 2]) * alpha;
                    a += alpha;
                    n += 1;
                }
            }
            let q = (ty * s + tx) * 4;
            for (k, sum) in [r, g, b].into_iter().enumerate() {
                if let Some(mean) = sum.checked_div(a) {
                    out[q + k] = u8::try_from(mean).unwrap_or(u8::MAX);
                }
            }
            out[q + 3] = u8::try_from(a / n.max(1)).unwrap_or(u8::MAX);
        }
    }
    Some(out)
}

/// The tray of this platform, or the reason there is none. `start_with_system` is whether CrewCraft starts when the
/// person signs in to the computer, or `None` to leave that item out of the menu.
pub fn start(wake: Wake, start_with_system: Option<bool>) -> Result<Tray, String> {
    Tray::start(wake, start_with_system)
}

#[cfg(any(windows, target_os = "macos"))]
pub use native::Tray;

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
pub use sni::Tray;

/// No tray on phones.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub struct Tray;

#[cfg(any(target_os = "ios", target_os = "android"))]
impl Tray {
    fn start(_wake: Wake, _start_with_system: Option<bool>) -> Result<Self, String> {
        Err("phones have no tray".to_owned())
    }

    /// There is none to lose.
    pub fn is_gone(&self) -> bool {
        false
    }

    /// Nothing to show.
    pub fn show(&mut self, _status: &TrayStatus) {}

    /// Nothing to show.
    pub fn start_with_system(&mut self, _on: bool) {}

    /// Nothing to choose.
    pub fn poll(&mut self) -> Vec<TrayAction> {
        Vec::new()
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod native {
    use std::sync::{Arc, mpsc};

    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{START_WITH_SYSTEM, TrayAction, TrayStatus, Wake, icon_rgba};

    /// The notification-area icon (Windows) or menu-bar extra (macOS), with Open, the start-with-the-system check
    /// item (when it is offered) and Exit in its menu.
    pub struct Tray {
        icon: TrayIcon,
        actions: mpsc::Receiver<TrayAction>,
        shown: String,
        start_item: Option<CheckMenuItem>,
    }

    impl Tray {
        pub(super) fn start(wake: Wake, start_with_system: Option<bool>) -> Result<Self, String> {
            let open = MenuItem::new("Open CrewCraft", true, None);
            let start_item = start_with_system.map(|on| CheckMenuItem::new(START_WITH_SYSTEM, true, on, None));
            let exit = MenuItem::new("Exit", true, None);
            let menu = Menu::new();
            menu.append(&open).map_err(|error| format!("tray menu: {error}"))?;
            if let Some(item) = &start_item {
                menu.append(item).map_err(|error| format!("tray menu: {error}"))?;
            }
            menu.append(&exit).map_err(|error| format!("tray menu: {error}"))?;
            let rgba = icon_rgba(32).ok_or("the app icon could not be decoded")?;
            let picture = Icon::from_rgba(rgba, 32, 32).map_err(|error| format!("tray icon: {error}"))?;
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("CrewCraft")
                .with_icon(picture)
                .build()
                .map_err(|error| format!("tray: {error}"))?;
            let (send, actions) = mpsc::channel();
            let (open_id, exit_id): (MenuId, MenuId) = (open.id().clone(), exit.id().clone());
            let start_id: Option<MenuId> = start_item.as_ref().map(|item| item.id().clone());
            let menu_send = send.clone();
            let menu_wake = wake.clone();
            // A handler replaces the crate's own channel, so every event is forwarded here, then the window woken.
            let on_menu: Arc<dyn Fn(MenuEvent) + Send + Sync> = Arc::new(move |event: MenuEvent| {
                let action = if event.id == open_id {
                    Some(TrayAction::Open)
                } else if event.id == exit_id {
                    Some(TrayAction::Exit)
                } else if Some(&event.id) == start_id.as_ref() {
                    Some(TrayAction::StartWithSystem)
                } else {
                    None
                };
                if let Some(action) = action {
                    let _ = menu_send.send(action);
                    menu_wake();
                }
            });
            MenuEvent::set_event_handler(Some(on_menu));
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                    let _ = send.send(TrayAction::Open);
                    wake();
                }
            }));
            Ok(Self { icon, actions, shown: String::new(), start_item })
        }

        /// The system keeps the icon as long as the app runs.
        pub fn is_gone(&self) -> bool {
            false
        }

        /// Show whether CrewCraft starts with the system. The system flips the check itself when the item is chosen,
        /// so this is also how a change that failed is put back.
        pub fn start_with_system(&mut self, on: bool) {
            if let Some(item) = &self.start_item {
                item.set_checked(on);
            }
        }

        /// Show `status` (the tooltip; only when it changed).
        pub fn show(&mut self, status: &TrayStatus) {
            let text = status.tooltip();
            if text != self.shown {
                let _ = self.icon.set_tooltip(Some(text.clone()));
                self.shown = text;
            }
        }

        /// What the person chose since the last poll.
        pub fn poll(&mut self) -> Vec<TrayAction> {
            self.actions.try_iter().collect()
        }
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
pub mod sni {
    //! StatusNotifierItem (`org.kde.StatusNotifierItem`) with its menu (`com.canonical.dbusmenu`), the tray protocol
    //! of KDE, Xfce, Cinnamon, LXQt and GNOME's AppIndicator extension. Served over `zbus`.

    use std::collections::HashMap;
    use std::sync::mpsc;

    use zbus::object_server::SignalEmitter;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Structure, Value};

    use super::{START_WITH_SYSTEM, TrayAction, TrayStatus, Wake, icon_rgba};

    pub const ITEM_PATH: &str = "/StatusNotifierItem";
    pub const MENU_PATH: &str = "/MenuBar";
    /// Menu item ids (0 is the root).
    pub const OPEN_ID: i32 = 1;
    pub const EXIT_ID: i32 = 2;
    pub const START_ID: i32 = 3;

    /// One icon picture: width, height, ARGB32 in network byte order.
    pub type Pixmap = (i32, i32, Vec<u8>);
    /// The tooltip: icon name, icon pictures, title, text.
    pub type ToolTip = (String, Vec<Pixmap>, String, String);

    /// The icon's object.
    pub struct Item {
        tooltip: String,
        attention: bool,
        pixmap: Vec<Pixmap>,
        actions: mpsc::Sender<TrayAction>,
        wake: Wake,
    }

    impl Item {
        pub fn new(actions: mpsc::Sender<TrayAction>, wake: Wake) -> Self {
            let pixmap = icon_rgba(32).map(|rgba| vec![(32, 32, argb(&rgba))]).unwrap_or_default();
            Self { tooltip: "CrewCraft".to_owned(), attention: false, pixmap, actions, wake }
        }

        fn send(&self, action: TrayAction) {
            let _ = self.actions.send(action);
            (self.wake)();
        }
    }

    /// RGBA to the ARGB32 big-endian layout StatusNotifierItem uses.
    pub fn argb(rgba: &[u8]) -> Vec<u8> {
        rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[3], p[0], p[1], p[2]]).collect()
    }

    #[zbus::interface(name = "org.kde.StatusNotifierItem")]
    impl Item {
        /// A click on the icon opens the window.
        fn activate(&self, _x: i32, _y: i32) {
            self.send(TrayAction::Open);
        }

        fn secondary_activate(&self, _x: i32, _y: i32) {}

        fn context_menu(&self, _x: i32, _y: i32) {}

        fn scroll(&self, _delta: i32, _orientation: String) {}

        #[zbus(property)]
        fn category(&self) -> String {
            "Communications".to_owned()
        }

        #[zbus(property)]
        fn id(&self) -> String {
            "crewcraft".to_owned()
        }

        #[zbus(property)]
        fn title(&self) -> String {
            "CrewCraft".to_owned()
        }

        #[zbus(property)]
        fn status(&self) -> String {
            if self.attention { "NeedsAttention" } else { "Active" }.to_owned()
        }

        #[zbus(property)]
        fn window_id(&self) -> i32 {
            0
        }

        #[zbus(property)]
        fn icon_name(&self) -> String {
            String::new()
        }

        #[zbus(property)]
        fn icon_pixmap(&self) -> Vec<Pixmap> {
            self.pixmap.clone()
        }

        #[zbus(property)]
        fn attention_icon_name(&self) -> String {
            String::new()
        }

        #[zbus(property)]
        fn attention_icon_pixmap(&self) -> Vec<Pixmap> {
            self.pixmap.clone()
        }

        #[zbus(property)]
        fn tool_tip(&self) -> ToolTip {
            (String::new(), Vec::new(), "CrewCraft".to_owned(), self.tooltip.clone())
        }

        #[zbus(property)]
        fn item_is_menu(&self) -> bool {
            false
        }

        #[zbus(property)]
        fn menu(&self) -> OwnedObjectPath {
            OwnedObjectPath::try_from(MENU_PATH).unwrap_or_default()
        }

        #[zbus(signal)]
        async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal)]
        async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
    }

    /// The icon's menu: Open, the start-with-the-system check item (when it is offered) and Exit.
    pub struct MenuBar {
        actions: mpsc::Sender<TrayAction>,
        wake: Wake,
        /// Whether CrewCraft starts with the system; `None` when that cannot be offered here.
        start: Option<bool>,
        /// Goes up each time the menu changes, so a tray host reads it again.
        revision: u32,
    }

    impl MenuBar {
        pub fn new(actions: mpsc::Sender<TrayAction>, wake: Wake, start_with_system: Option<bool>) -> Self {
            Self { actions, wake, start: start_with_system, revision: 1 }
        }

        fn properties(&self, id: i32) -> HashMap<String, OwnedValue> {
            let mut map = HashMap::new();
            match (id, self.start) {
                (0, _) => {
                    map.insert("children-display".to_owned(), value("submenu"));
                }
                (OPEN_ID, _) => {
                    map.insert("label".to_owned(), value("Open CrewCraft"));
                }
                (EXIT_ID, _) => {
                    map.insert("label".to_owned(), value("Exit"));
                }
                (START_ID, Some(on)) => {
                    map.insert("label".to_owned(), value(START_WITH_SYSTEM));
                    map.insert("toggle-type".to_owned(), value("checkmark"));
                    map.insert("toggle-state".to_owned(), value(i32::from(on)));
                }
                _ => {}
            }
            map
        }

        fn node(&self, id: i32) -> OwnedValue {
            let children: Vec<OwnedValue> = Vec::new();
            value(Structure::from((id, self.properties(id), children)))
        }
    }

    fn value(v: impl Into<Value<'static>>) -> OwnedValue {
        OwnedValue::try_from(v.into()).unwrap_or_else(|_| OwnedValue::from(0u8))
    }

    /// One layout node `(id, properties, children)`; children are variants of the same structure.
    pub type Layout = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

    #[zbus::interface(name = "com.canonical.dbusmenu")]
    impl MenuBar {
        fn get_layout(&self, parent_id: i32, _recursion_depth: i32, _property_names: Vec<String>) -> (u32, Layout) {
            let shown = [OPEN_ID, START_ID, EXIT_ID].into_iter().filter(|id| *id != START_ID || self.start.is_some());
            let children = if parent_id == 0 { shown.map(|id| self.node(id)).collect() } else { Vec::new() };
            (self.revision, (parent_id, self.properties(parent_id), children))
        }

        fn get_group_properties(&self, ids: Vec<i32>, _property_names: Vec<String>) -> Vec<(i32, HashMap<String, OwnedValue>)> {
            ids.into_iter().map(|id| (id, self.properties(id))).collect()
        }

        fn get_property(&self, id: i32, name: String) -> zbus::fdo::Result<OwnedValue> {
            self.properties(id).remove(&name).ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no property {name} on item {id}")))
        }

        fn event(&self, id: i32, event_id: String, _data: OwnedValue, _timestamp: u32) {
            if event_id != "clicked" {
                return;
            }
            let action = match id {
                OPEN_ID => TrayAction::Open,
                EXIT_ID => TrayAction::Exit,
                START_ID if self.start.is_some() => TrayAction::StartWithSystem,
                _ => return,
            };
            let _ = self.actions.send(action);
            (self.wake)();
        }

        fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
            for (id, event_id, data, timestamp) in events {
                self.event(id, event_id, data, timestamp);
            }
            Vec::new()
        }

        fn about_to_show(&self, _id: i32) -> bool {
            false
        }

        fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
            (Vec::new(), Vec::new())
        }

        #[zbus(property)]
        fn version(&self) -> u32 {
            3
        }

        #[zbus(property)]
        fn text_direction(&self) -> String {
            "ltr".to_owned()
        }

        #[zbus(property)]
        fn status(&self) -> String {
            "normal".to_owned()
        }

        #[zbus(property)]
        fn icon_theme_path(&self) -> Vec<String> {
            Vec::new()
        }

        #[zbus(signal)]
        async fn layout_updated(emitter: &SignalEmitter<'_>, revision: u32, parent: i32) -> zbus::Result<()>;
    }

    /// The icon on the session bus, registered with the desktop's tray host.
    pub struct Tray {
        connection: zbus::blocking::Connection,
        actions: mpsc::Receiver<TrayAction>,
        shown: (String, bool),
    }

    impl Tray {
        pub(super) fn start(wake: Wake, start_with_system: Option<bool>) -> Result<Self, String> {
            let (send, actions) = mpsc::channel();
            let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
            let connection = zbus::blocking::connection::Builder::session()
                .and_then(|b| b.name(name.as_str()))
                .and_then(|b| b.serve_at(ITEM_PATH, Item::new(send.clone(), wake.clone())))
                .and_then(|b| b.serve_at(MENU_PATH, MenuBar::new(send, wake.clone(), start_with_system)))
                .and_then(|b| b.build())
                .map_err(|error| format!("no session bus for the tray: {error}"))?;
            let watcher =
                zbus::blocking::Proxy::new(&connection, "org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher", "org.kde.StatusNotifierWatcher")
                    .map_err(|error| format!("tray host: {error}"))?;
            watcher
                .call_method("RegisterStatusNotifierItem", &(name.as_str(),))
                .map_err(|error| format!("this desktop has no tray host (StatusNotifierWatcher): {error}"))?;
            wake_when_cut(&connection, wake).map_err(|error| format!("no thread for the tray: {error}"))?;
            Ok(Self { connection, actions, shown: (String::new(), false) })
        }

        /// Whether the desktop has lost the icon, because the connection was cut: then it takes a new `Tray`.
        pub fn is_gone(&self) -> bool {
            self.connection.is_closed()
        }

        /// Show `status`: the tooltip and, with unread messages or a problem, `NeedsAttention`.
        pub fn show(&mut self, status: &TrayStatus) {
            let next = (status.tooltip(), status.needs_attention());
            if next == self.shown {
                return;
            }
            let _ = update(&self.connection, &next.0, next.1);
            self.shown = next;
        }

        /// What the person chose since the last poll.
        pub fn poll(&mut self) -> Vec<TrayAction> {
            self.actions.try_iter().collect()
        }

        /// Show whether CrewCraft starts with the system.
        pub fn start_with_system(&mut self, on: bool) {
            let _ = check(&self.connection, on);
        }
    }

    /// Wake the app once `connection` is cut, so that it notices also while its window is hidden and nothing else happens.
    pub fn wake_when_cut(connection: &zbus::blocking::Connection, wake: Wake) -> std::io::Result<()> {
        let connection = connection.clone();
        let waiting = move || {
            connection.closed();
            wake();
        };
        std::thread::Builder::new().name("crewcraft-tray".to_owned()).spawn(waiting).map(|_| ())
    }

    /// Set the menu's start-with-the-system check, and tell the tray host the menu changed. A menu that does not
    /// offer the item stays without it.
    pub fn check(connection: &zbus::blocking::Connection, on: bool) -> zbus::Result<()> {
        let menu = connection.object_server().interface::<_, MenuBar>(MENU_PATH)?;
        let revision = {
            let mut state = menu.get_mut();
            if state.start.is_none() || state.start == Some(on) {
                return Ok(());
            }
            state.start = Some(on);
            state.revision += 1;
            state.revision
        };
        zbus::block_on(MenuBar::layout_updated(menu.signal_emitter(), revision, 0))
    }

    /// Set the served item's tooltip and attention, and tell the tray host.
    pub fn update(connection: &zbus::blocking::Connection, tooltip: &str, attention: bool) -> zbus::Result<()> {
        let item = connection.object_server().interface::<_, Item>(ITEM_PATH)?;
        {
            let mut state = item.get_mut();
            state.tooltip = tooltip.to_owned();
            state.attention = attention;
        }
        let emitter = item.signal_emitter();
        zbus::block_on(async {
            Item::new_tool_tip(emitter).await?;
            Item::new_status(emitter, if attention { "NeedsAttention" } else { "Active" }).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_follows_the_session() {
        let mut status = TrayStatus::default();
        assert_eq!(status.tooltip(), "CrewCraft: starting");
        assert!(status.observe(&Update::NeedsEnrollment));
        assert_eq!(status.tooltip(), "CrewCraft: not set up yet");
        assert!(status.observe(&Update::Enrolled { server: "chat.example.org".to_owned() }));
        assert_eq!(status.tooltip(), "CrewCraft: signed out");
        assert!(status.observe(&Update::SignedIn { email: "a@example.org".to_owned(), rooms: vec!["general".to_owned()] }));
        assert_eq!(status.tooltip(), "CrewCraft: signed in as a@example.org");
        assert!(!status.needs_attention());
        assert!(status.observe(&Update::Unread { room: "general".to_owned(), unread: 2 }));
        assert!(status.observe(&Update::ReadState { room: "design".to_owned(), unread: 1 }));
        assert_eq!(status.tooltip(), "CrewCraft: signed in as a@example.org · 3 unread");
        assert!(status.needs_attention());
        assert!(!status.observe(&Update::Unread { room: "general".to_owned(), unread: 2 }), "no change, no redraw");
        assert!(status.observe(&Update::Unread { room: "general".to_owned(), unread: 0 }));
        assert_eq!(status.tooltip(), "CrewCraft: signed in as a@example.org · 1 unread");
        assert!(status.observe(&Update::Failed("The connection was lost. Sign in again with a new code.".to_owned())));
        assert!(status.observe(&Update::SignedOut));
        assert_eq!(status.tooltip(), "CrewCraft: signed out · The connection was lost. Sign in again with a new code.");
        assert!(status.needs_attention(), "the problem stays until the next sign-in");
        assert!(status.observe(&Update::SignedIn { email: "a@example.org".to_owned(), rooms: Vec::new() }));
        assert_eq!(status.tooltip(), "CrewCraft: signed in as a@example.org");
    }

    #[test]
    fn a_long_tooltip_is_cut_for_windows() {
        let mut status = TrayStatus::default();
        status.observe(&Update::Failed("x".repeat(300)));
        let text = status.tooltip();
        assert_eq!(text.chars().count(), TOOLTIP_MAX);
        assert!(text.ends_with('…'));
    }

    #[test]
    fn the_icon_is_averaged_down() {
        let rgba = icon_rgba(32).unwrap();
        assert_eq!(rgba.len(), 32 * 32 * 4);
        assert!(rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 255), "the icon is not all transparent");
        // A 2x2 picture: one opaque red pixel and three transparent ones becomes red at a quarter alpha.
        let small = downscale(&[255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 2, 2, 1).unwrap();
        assert_eq!(small, [255, 0, 0, 63]);
        assert_eq!(downscale(&[0; 4], 1, 1, 2), None, "never scales up");
        assert_eq!(downscale(&[0; 3], 1, 1, 1), None, "the buffer must match its size");
    }

    #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
    mod linux {
        use std::os::unix::net::UnixStream;
        use std::sync::{Arc, mpsc};

        use zbus::zvariant::{OwnedValue, Structure};

        use super::super::sni::{EXIT_ID, Item, Layout, MENU_PATH, MenuBar, OPEN_ID, Pixmap, START_ID, ToolTip, argb, check, update, wake_when_cut};
        use super::super::{START_WITH_SYSTEM, TrayAction, Wake};

        /// The served objects and a client, peer to peer over a socket pair (no session bus needed). The menu
        /// offers starting with the system when `start_with_system` says whether it is on.
        fn pair() -> (zbus::blocking::Connection, zbus::blocking::Connection, mpsc::Receiver<TrayAction>) {
            pair_with(None)
        }

        fn pair_with(start_with_system: Option<bool>) -> (zbus::blocking::Connection, zbus::blocking::Connection, mpsc::Receiver<TrayAction>) {
            let (a, b) = UnixStream::pair().unwrap();
            let (send, actions) = mpsc::channel();
            let wake: Wake = Arc::new(|| {});
            let guid = zbus::Guid::generate();
            let server = std::thread::spawn(move || {
                zbus::blocking::connection::Builder::async_io_unix_stream(a)
                    .server(guid)
                    .unwrap()
                    .p2p()
                    .serve_at("/StatusNotifierItem", Item::new(send.clone(), wake.clone()))
                    .unwrap()
                    .serve_at(MENU_PATH, MenuBar::new(send, wake, start_with_system))
                    .unwrap()
                    .build()
                    .unwrap()
            });
            let client = zbus::blocking::connection::Builder::async_io_unix_stream(b).p2p().build().unwrap();
            (server.join().unwrap(), client, actions)
        }

        /// A proxy that reads properties fresh each time, as a tray host does after `NewToolTip` or `NewStatus`.
        fn proxy<'a>(client: &'a zbus::blocking::Connection, path: &'a str, interface: &'a str) -> zbus::blocking::Proxy<'a> {
            zbus::blocking::proxy::Builder::new(client)
                .destination("org.kde.StatusNotifierItem-1-1")
                .unwrap()
                .path(path)
                .unwrap()
                .interface(interface)
                .unwrap()
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .unwrap()
        }

        #[test]
        fn the_item_shows_the_status_and_a_click_opens() {
            let (server, client, actions) = pair();
            let item = proxy(&client, "/StatusNotifierItem", "org.kde.StatusNotifierItem");
            assert_eq!(item.get_property::<String>("Status").unwrap(), "Active");
            assert_eq!(item.get_property::<String>("Category").unwrap(), "Communications");
            let pixmaps: Vec<Pixmap> = item.get_property("IconPixmap").unwrap();
            assert_eq!((pixmaps[0].0, pixmaps[0].1, pixmaps[0].2.len()), (32, 32, 32 * 32 * 4));
            update(&server, "CrewCraft: signed in as a@example.org · 3 unread", true).unwrap();
            let tip: ToolTip = item.get_property("ToolTip").unwrap();
            assert_eq!(tip.3, "CrewCraft: signed in as a@example.org · 3 unread");
            assert_eq!(item.get_property::<String>("Status").unwrap(), "NeedsAttention");
            item.call_method("Activate", &(0i32, 0i32)).unwrap();
            assert_eq!(actions.try_iter().collect::<Vec<_>>(), [TrayAction::Open]);
            assert_eq!(argb(&[1, 2, 3, 4]), [4, 1, 2, 3]);
        }

        #[test]
        fn the_menu_offers_open_and_exit() {
            let (_server, client, actions) = pair();
            let menu = proxy(&client, MENU_PATH, "com.canonical.dbusmenu");
            let (_, layout): (u32, Layout) = menu.call("GetLayout", &(0i32, -1i32, Vec::<String>::new())).unwrap();
            assert_eq!(layout.0, 0);
            assert_eq!(layout.2.len(), 2);
            let labels: Vec<String> = layout
                .2
                .iter()
                .map(|child| {
                    let structure: Structure = child.try_clone().unwrap().try_into().unwrap();
                    let (id, props, _): Layout = structure.try_into().unwrap();
                    format!("{id}={}", String::try_from(props["label"].try_clone().unwrap()).unwrap())
                })
                .collect();
            assert_eq!(labels, [format!("{OPEN_ID}=Open CrewCraft"), format!("{EXIT_ID}=Exit")]);
            let none = OwnedValue::from(0i32);
            menu.call_method("Event", &(EXIT_ID, "clicked", &none, 0u32)).unwrap();
            menu.call_method("Event", &(OPEN_ID, "hovered", &none, 0u32)).unwrap();
            menu.call_method("Event", &(OPEN_ID, "clicked", &none, 0u32)).unwrap();
            assert_eq!(actions.try_iter().collect::<Vec<_>>(), [TrayAction::Exit, TrayAction::Open]);
        }

        /// The menu as a tray host reads it: its revision, then each item's id, label and check (`None` when the
        /// item is not a check item).
        fn items(menu: &zbus::blocking::Proxy<'_>) -> (u32, Vec<(i32, String, Option<i32>)>) {
            let (revision, layout): (u32, Layout) = menu.call("GetLayout", &(0i32, -1i32, Vec::<String>::new())).unwrap();
            let items = layout
                .2
                .iter()
                .map(|child| {
                    let structure: Structure = child.try_clone().unwrap().try_into().unwrap();
                    let (id, props, _): Layout = structure.try_into().unwrap();
                    let label = String::try_from(props["label"].try_clone().unwrap()).unwrap();
                    let checked = props.get("toggle-state").map(|state| i32::try_from(state.try_clone().unwrap()).unwrap());
                    assert_eq!(checked.is_some(), props.contains_key("toggle-type"), "a check needs its type to be drawn");
                    (id, label, checked)
                })
                .collect();
            (revision, items)
        }

        #[test]
        fn the_menu_offers_starting_with_the_system_as_a_check_that_follows_what_is_set() {
            let (server, client, actions) = pair_with(Some(false));
            let menu = proxy(&client, MENU_PATH, "com.canonical.dbusmenu");
            let (first, shown) = items(&menu);
            // Between Open and Exit, so Exit stays last.
            assert_eq!(shown.iter().map(|item| item.0).collect::<Vec<_>>(), [OPEN_ID, START_ID, EXIT_ID]);
            assert_eq!(shown[1], (START_ID, START_WITH_SYSTEM.to_owned(), Some(0)));
            assert_eq!((shown[0].2, shown[2].2), (None, None));

            // Choosing it asks; the check moves only when the app says it is set.
            let none = OwnedValue::from(0i32);
            menu.call_method("Event", &(START_ID, "clicked", &none, 0u32)).unwrap();
            assert_eq!(actions.try_iter().collect::<Vec<_>>(), [TrayAction::StartWithSystem]);
            assert_eq!(items(&menu), (first, shown));

            check(&server, true).unwrap();
            let (second, shown) = items(&menu);
            assert_eq!(shown[1].2, Some(1));
            assert!(second > first, "a tray host reads the menu again only when its revision went up");
            check(&server, true).unwrap();
            assert_eq!(items(&menu).0, second, "nothing changed, so nothing is read again");
            check(&server, false).unwrap();
            let (third, shown) = items(&menu);
            assert_eq!(shown[1].2, Some(0));
            assert!(third > second);
        }

        #[test]
        fn the_app_is_woken_when_the_connection_is_cut() {
            let (server, client, _actions) = pair();
            let (woken, wakes) = mpsc::channel();
            let wake: Wake = Arc::new(move || {
                let _ = woken.send(());
            });
            wake_when_cut(&server, wake).unwrap();
            assert!(wakes.try_recv().is_err() && !server.is_closed());
            client.close().unwrap();
            wakes.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            assert!(server.is_closed());
        }

        #[test]
        fn a_menu_that_cannot_offer_starting_with_the_system_leaves_it_out() {
            let (server, client, actions) = pair();
            let menu = proxy(&client, MENU_PATH, "com.canonical.dbusmenu");
            let (first, shown) = items(&menu);
            assert_eq!(shown.iter().map(|item| item.0).collect::<Vec<_>>(), [OPEN_ID, EXIT_ID]);
            let none = OwnedValue::from(0i32);
            menu.call_method("Event", &(START_ID, "clicked", &none, 0u32)).unwrap();
            assert_eq!(actions.try_iter().collect::<Vec<_>>(), []);
            check(&server, true).unwrap();
            assert_eq!(items(&menu), (first, shown));
        }
    }
}
