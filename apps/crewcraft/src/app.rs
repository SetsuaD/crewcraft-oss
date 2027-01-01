//! The desktop app: the window (`crewcraft-desktop-ui`) wired to enrollment, the saved device and the connection
//! worker. Task T309.
//!
//! Owns: the app's lifecycle (enroll, authenticator setup, sign in, chat, sign out, connection lost), where the
//! enrolled device is saved, and how worker and enrollment events become window updates. Called by: `main.rs`, which
//! runs `DesktopApp` in an eframe window, and `crewcraft-android`, which runs it on Android (T401). Calls: `enrollment`, `device_store`, `worker`, and a `Join` that turns an
//! invitation link into a server endpoint and an enrollment code (`join_from_link`; tests pass their own). Task T311
//! moved joining off the window's thread. Task T313 seals the saved device with the key store (`key_vault`; tests
//! pass an in-memory one), unless the person has opted out with `PLAIN_RECORD_SETTING`. Task T403 adds phones: with
//! a hardware key store (`Controller::start_with_hardware_keys`) each enrollment makes its device key inside that
//! store and the record only names it. Task T314 applies the appearance (`load_appearance`): a theme, light or dark,
//! and the organization's name in the title bar.
//!
//! Everything that does not need a window is in `Controller`, so it is tested without one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crewcraft_desktop_ui::appearance::{Appearance, Device};
use crewcraft_desktop_ui::{AccessEnds, Action, AppPackage, CallWindowOffer, Update, Window};
use crewcraft_enroll::{EnrollmentCode, InvitationLink};
use crewcraft_proto::server_look::ServerLook;
use crewcraft_ui_model::guest::GuestCommand;
use crewcraft_ui_model::library::{self, News, Put};
use crewcraft_ui_model::{Command, DeviceChoice};
use zeroize::Zeroizing;

use crate::app_install::Updater;
use crate::app_package::{Package, PackageNews};
use crate::bootstrap_transport::MAX_CONFIRMATION_WINDOW;
use crate::call_sound::{CallDesk, CallDevices, system_devices};
use crate::device::{DeviceError, StoredDevice};
use crate::device_store::{DeviceStore, StoreError};
use crate::enroll_client::{BrowserProblem, ERR_EXTERNAL_REFUSED, ERR_HAS_ACCOUNT, ERR_NOT_CONFIRMED, ERR_RATE_LIMITED};
use crate::enrollment::{Enrollment, EnrollmentEvent, KeySource};
use crate::file_manager::{FileManager, OwnFileManager};
use crate::hardware_key::{HardwareKeys, new_alias};
use crate::key_vault::{OpenVault, SystemVault};
use crate::lab_client::LabError;
use crate::phone_files::{FileDesk, PhoneFiles, Step, remove_copy};
use crate::phone_sound::{PhoneDevices, PhoneSound};
use crate::renewal::{SavedCertificate, access_ends};
use crate::ringer::Ringer;
use crate::saved_file::{View, Viewer};
use crate::server_endpoint::ServerEndpoint;
use crate::signed_in::{Credentials, valid_email};
use crate::ticket_file::TicketFile;
use crate::unsent_file::{Pace, UnsentFile};
use crate::voice_clip::{Step as VoiceStep, VoiceDesk};
use crate::worker::{Browser, Event, Installed, Problem, Worker, WorkerConfig, wall_ms};

/// The one saved server profile of the first beta. Several servers come later.
pub const PROFILE: &str = "default";

/// A file in the data folder whose presence opts out of the key store: the enrollment is then kept in a plain file
/// protected only by its permissions (docs/SECURITY-DESIGN.md section 2). Only for a computer with no key store; the
/// person creates it by hand, and nothing in CrewCraft ever does.
pub const PLAIN_RECORD_SETTING: &str = "plain-device-record";

/// The appearance settings file in the data folder (crewcraft-desktop-ui `appearance::parse_settings`): the theme,
/// light or dark, and the organization's name. Optional; written by the person or an organization's installer.
pub const APPEARANCE_FILE: &str = "appearance.toml";

/// A theme addon in the data folder (REQUIREMENTS 2.19), checked like any addon (format, contrast, not a built-in
/// id) before it may be chosen in `APPEARANCE_FILE`. The themes that the server hands out (T653) are there beside it.
pub const THEME_ADDON_FILE: &str = "theme-addon.toml";

/// The appearance from the data folder `dir` (`APPEARANCE_FILE`, `THEME_ADDON_FILE`) and the look the server gave
/// (`look_file`), and anything refused, in words for the person. A missing folder or file is not a problem: the defaults apply.
pub fn load_appearance(dir: Option<&Path>) -> (Appearance, Vec<String>) {
    appearance_with(dir, &dir.map(crate::look_file::load).unwrap_or_default())
}

fn appearance_with(dir: Option<&Path>, look: &ServerLook) -> (Appearance, Vec<String>) {
    let read = |name: &str, max: usize| -> Result<Option<Vec<u8>>, String> {
        let Some(dir) = dir else { return Ok(None) };
        let path = dir.join(name);
        match std::fs::symlink_metadata(&path) {
            Err(_) => Ok(None),
            Ok(meta) if !meta.is_file() => Err(format!("{name} is not a regular file, so it was not used.")),
            Ok(meta) if meta.len() > max as u64 => Err(format!("{name} is larger than {max} bytes, so it was not used.")),
            Ok(_) => std::fs::read(&path).map(Some).map_err(|error| format!("{name} could not be read ({error}).")),
        }
    };
    let mut problems = Vec::new();
    let settings = match read(APPEARANCE_FILE, crewcraft_desktop_ui::appearance::MAX_SETTINGS_BYTES) {
        Ok(bytes) => bytes,
        Err(problem) => {
            problems.push(problem);
            None
        }
    };
    let addon = match read(THEME_ADDON_FILE, crewcraft_desktop_ui::appearance::MAX_ADDON_BYTES) {
        Ok(bytes) => bytes,
        Err(problem) => {
            problems.push(problem);
            None
        }
    };
    let settings_text = match settings.map(String::from_utf8) {
        Some(Ok(text)) => Some(text),
        Some(Err(_)) => {
            problems.push(format!("{APPEARANCE_FILE} is not UTF-8 text, so it was not used."));
            None
        }
        None => None,
    };
    let (appearance, more) = Appearance::resolve_with(settings_text.as_deref(), addon.as_deref(), look);
    problems.extend(more);
    (appearance, problems)
}

/// Whether the person has opted out of the key store for the data folder `dir` (`PLAIN_RECORD_SETTING`).
pub fn plain_record_chosen(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir.join(PLAIN_RECORD_SETTING)).is_ok_and(|metadata| metadata.is_file())
}

/// The device store for the data folder `dir`: sealed with the key store, or plain if the person opted out. The
/// error is shown to the person as written.
fn open_store(dir: &Path, open_vault: OpenVault<'_>) -> Result<DeviceStore, String> {
    if plain_record_chosen(dir) {
        return DeviceStore::open(dir).map_err(store_problem);
    }
    let vault = match open_vault() {
        Ok(vault) => vault,
        Err(_) => {
            // Make the (owner-only) folder the message names, so the person can opt out there. Nothing is saved in it.
            let _ = DeviceStore::open(dir);
            return Err(no_key_store(dir));
        }
    };
    DeviceStore::open_sealed(dir, vault).map_err(store_problem)
}

/// The file in the data folder that remembers the email last used to sign in, or enrolled for (not a secret; it fills the form).
pub const LAST_EMAIL_FILE: &str = "last-email";
const MAX_EMAIL_FILE: u64 = 512;

/// The email last used to sign in, if one was saved in `dir`.
pub fn read_last_email(dir: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(dir.join(LAST_EMAIL_FILE)).ok()?.take(MAX_EMAIL_FILE).read_to_string(&mut text).ok()?;
    let email = text.trim();
    (!email.is_empty() && email.len() < MAX_EMAIL_FILE as usize && !email.chars().any(char::is_control)).then(|| email.to_owned())
}

/// Remember `email` in `dir` for the next start. Best effort: a failure only means the form starts empty.
pub fn write_last_email(dir: &std::path::Path, email: &str) {
    write_note(&dir.join(LAST_EMAIL_FILE), email);
}

/// The file in the data folder that says that the person signs in through their organization (T523). Without it they sign in
/// with a password, or nobody has signed in here yet.
pub const SIGN_IN_WAY_FILE: &str = "sign-in-way";
const BY_ORGANIZATION: &str = "organization";

fn signs_in_by_organization(dir: &std::path::Path) -> bool {
    use std::io::Read;
    let mut text = String::new();
    let file = std::fs::File::open(dir.join(SIGN_IN_WAY_FILE));
    file.is_ok_and(|file| file.take(MAX_EMAIL_FILE).read_to_string(&mut text).is_ok()) && text.trim() == BY_ORGANIZATION
}

/// Write a small file that is not secret but nobody else's business. Best effort.
fn write_note(path: &std::path::Path, text: &str) {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if let Ok(mut file) = options.open(path) {
        use std::io::Write;
        let _ = file.write_all(text.as_bytes());
    }
}

/// Turns an invitation link into the endpoint to enroll at and the invitation code. It may connect to the server
/// (to fetch its root certificate against the link's fingerprint). The error is shown to the person as written.
pub type Join = Box<dyn Fn(&str) -> Result<(ServerEndpoint, EnrollmentCode), String> + Send>;

/// Called after any event is queued for the app, to wake the window. Must not block.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// How long joining from a link may take to reach the server and fetch its root certificate.
pub const JOIN_TIMEOUT: Duration = Duration::from_secs(15);

/// The `Join` the app uses: parse the invitation link, fetch the server's root certificate over TLS and accept it
/// only if it matches the link's fingerprint (`ServerEndpoint::from_invitation`), and hand back the invitation code.
pub fn join_from_link(timeout: Duration) -> Join {
    Box::new(move |text: &str| {
        let link = InvitationLink::parse(text.trim())
            .map_err(|_| "That is not a CrewCraft invitation link. Copy the whole link your administrator sent.".to_owned())?;
        let endpoint = ServerEndpoint::from_invitation(&link, timeout).map_err(|error| match error {
            LabError::Trust => "The server did not prove it is the one in the invitation, so CrewCraft did not connect.".to_owned(),
            LabError::Address => "The server address in the invitation is not valid.".to_owned(),
            _ => "The server in the invitation could not be reached. Check the network and try again.".to_owned(),
        })?;
        Ok((endpoint, link.code().clone()))
    })
}

/// The window update for a link the app was opened with (task T405: an Android intent; later, the desktop's link
/// handlers): `InvitationLink` for a well-formed CrewCraft invitation link, `None` for anything else, which is
/// dropped without a word, so a stray link cannot put text in the form.
pub fn opened_with_link(text: &str) -> Option<Update> {
    let text = text.trim();
    InvitationLink::parse(text).ok().map(|_| Update::InvitationLink(Zeroizing::new(text.to_owned())))
}

type Started = Result<(Enrollment, Receiver<EnrollmentEvent>), String>;

/// Where the enrolled device is kept: the platform's per-user data folder plus `CrewCraft`. `None` when the
/// environment names no home folder.
pub fn data_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        var("APPDATA").map(|dir| dir.join("CrewCraft"))
    } else if cfg!(target_os = "ios") {
        crate::ios::data_dir(var("HOME"))
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|home| home.join("Library").join("Application Support").join("CrewCraft"))
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|home| home.join(".local").join("share"))).map(|dir| dir.join("crewcraft"))
    }
}

/// The name this device is enrolled under, as the server's device list shows it.
pub fn device_name() -> String {
    let os = match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        "android" => return "CrewCraft on Android".to_owned(),
        "ios" => return "CrewCraft on iOS".to_owned(),
        other => other,
    };
    format!("CrewCraft desktop on {os}")
}

/// The release version `cargo xtask` stamps into this build.
pub(crate) const OWN_VERSION: Option<&str> = option_env!("CREWCRAFT_VERSION");

/// The version in words, for the About dialog.
fn about_version() -> String {
    OWN_VERSION.map_or_else(|| "Built from source, without a version".to_owned(), |version| format!("Version {version}"))
}

/// The app without its window: it takes the window's actions and gives back window updates.
pub struct Controller {
    store: Option<DeviceStore>,
    /// The data folder, for the remembered email.
    dir: Option<PathBuf>,
    /// Runs on a short-lived thread for each enrollment, so reaching the server never blocks the window.
    join: Arc<Mutex<Join>>,
    joining: Option<Receiver<Started>>,
    wake: Wake,
    config: WorkerConfig,
    enrollment: Option<(Enrollment, Receiver<EnrollmentEvent>)>,
    worker: Option<(Worker, Receiver<Event>)>,
    /// What the window shows for each direct message instead of its name (task T318).
    labels: BTreeMap<String, String>,
    /// The name people gave each room, by its short name (task T319c).
    names: BTreeMap<String, String>,
    /// The person's teams: a channel is called by its team's name and its own (task T534).
    teams: Vec<crewcraft_proto::teams::Team>,
    /// The hardware key store new device keys are made in; `None` on the desktop (software keys, sealed records).
    hardware: Option<Arc<dyn HardwareKeys>>,
    /// Opens an organization's sign-in page (tasks T611h, T611i): the system browser, or a test's or a phone's own.
    browser: Browser,
    /// Opens the links of messages (task T473): on a computer also `http` ones, else as `browser`.
    links: Browser,
    /// Opens a saved file or its folder, on a computer (task T514); phones have their own way of keeping one.
    viewer: Option<Viewer>,
    /// Shows libraries on a computer (task T550).
    file_manager: Option<Arc<dyn FileManager>>,
    /// The file saved last.
    saved: Option<(PathBuf, View)>,
    /// The microphone and speaker for calls (T451, T452): the system's, or a test's own.
    call_desk: Arc<CallDesk>,
    /// Someone looks for the devices there are.
    looking: Vec<Receiver<Update>>,
    /// The tone of the call that rings (T476), and whether the person was told that there is nothing to play it on.
    ringer: Option<Ringer>,
    voice: VoiceDesk,
    no_ringer_told: Arc<AtomicBool>,
    /// The version this app was released as (T413b); `None` for a build from source, which never asks for a newer one.
    version: Option<String>,
    /// How this app gets its newer version (T599), the package that is ready, the installation that runs, whether the app is
    /// to end for it, and what keeps the new version waiting until it has.
    updater: Option<Updater>,
    package: Option<Package>,
    /// How the organization wants the app to look, until the app took it (T653).
    look: Option<Box<ServerLook>>,
    installing: Option<Receiver<Result<Option<ChildStdin>, String>>>,
    ends_for_update: bool,
    _waits: Option<ChildStdin>,
    /// The worker's last `CertificateEnds`, and what the window was last told of it (task T242d).
    certificate: Option<(i64, bool)>,
    access_sent: Option<AccessEnds>,
    /// Photos and files from the phone's own pickers (task T429); `None` on a computer.
    files: Option<FileDesk>,
    /// Where this device keeps what was not sent, who is signed in, and when it is written (task T435).
    unsent: Option<UnsentFile>,
    person: Option<String>,
    pace: Pace,
    /// The person signs in through their organization (T523), as the window was told and the file says.
    by_organization: bool,
    /// How the enrollment that runs, and the sign-in that was last tried, are done. A session that is taken up again by its
    /// ticket says nothing about the way.
    enrolls_by_organization: bool,
    tries_organization: Option<bool>,
}

/// What a phone gives the app.
pub struct Phone {
    /// Where its device keys are made and stay.
    pub keys: Arc<dyn HardwareKeys>,
    /// Opens a page in the phone's browser (`loopback::phone_browser`).
    pub browser: Browser,
    /// Its pickers for photos and files, and its way to keep a file (task T429). Without them the app asks for a path,
    /// as on a computer.
    pub files: Option<Arc<dyn PhoneFiles>>,
    /// Its side of a call's sound (task T455). Without it calls use the devices as on a computer.
    pub sound: Option<Arc<dyn PhoneSound>>,
}

impl Controller {
    /// Open the device store in `dir`, sealed with the operating system's key store (`SystemVault`), and start from
    /// what it holds: the saved device (sign-in) or none (enroll).
    pub fn start(dir: Option<PathBuf>, join: Join, wake: Wake, config: WorkerConfig) -> (Self, Vec<Update>) {
        Self::start_with_vault(dir, SystemVault::opener(), join, wake, config)
    }

    /// `start` with the key store `open_vault` opens (tests pass an in-memory one). It is not opened when there is no
    /// data folder or the person has opted out of the key store (`PLAIN_RECORD_SETTING`). When it cannot be opened, or
    /// does not answer, the app says so and still starts; it never falls back to a plain file on its own.
    pub fn start_with_vault(dir: Option<PathBuf>, open_vault: OpenVault<'_>, join: Join, wake: Wake, config: WorkerConfig) -> (Self, Vec<Update>) {
        Self::start_as(OWN_VERSION, dir, open_vault, join, wake, config)
    }

    /// `start_with_vault` for an app released as `version` (T413b; tests pass their own), or for one that was not
    /// released, which never asks its server for a newer one.
    pub fn start_as(
        version: Option<&str>,
        dir: Option<PathBuf>,
        open_vault: OpenVault<'_>,
        join: Join,
        wake: Wake,
        config: WorkerConfig,
    ) -> (Self, Vec<Update>) {
        let updater = version.and(dir.as_deref()).and_then(Updater::here);
        Self::start_updating(version, updater, dir, open_vault, join, wake, config)
    }

    /// `start_as` with another way to get and install newer versions (T599; tests).
    pub fn start_updating(
        version: Option<&str>,
        updater: Option<Updater>,
        dir: Option<PathBuf>,
        open_vault: OpenVault<'_>,
        join: Join,
        wake: Wake,
        config: WorkerConfig,
    ) -> (Self, Vec<Update>) {
        Self::start_with_store((version, updater), dir, |dir| open_store(dir, open_vault), None, join, wake, config)
    }

    /// Start a phone app whose device keys live in the hardware key store `keys` (the Android Keystore; tests pass
    /// `hardware_key::MemoryKeys`). The record in `dir` names the key and holds no secret (`DeviceStore::open_hardware`).
    pub fn start_with_hardware_keys(
        dir: Option<PathBuf>,
        keys: Arc<dyn HardwareKeys>,
        join: Join,
        wake: Wake,
        config: WorkerConfig,
    ) -> (Self, Vec<Update>) {
        Self::start_phone(dir, Phone { keys, browser: Arc::new(crate::loopback::open_browser), files: None, sound: None }, join, wake, config)
    }

    /// `start_with_hardware_keys` on a phone, whose pages open with its own call (task T414a). The call is needed from
    /// the start: a saved device's connection begins here.
    pub fn start_phone(dir: Option<PathBuf>, phone: Phone, join: Join, wake: Wake, config: WorkerConfig) -> (Self, Vec<Update>) {
        let store_keys = phone.keys.clone();
        // Its store updates it.
        Self::start_with_store(
            (OWN_VERSION, None),
            dir,
            move |dir| DeviceStore::open_hardware(dir, store_keys).map_err(store_problem),
            Some(phone),
            join,
            wake,
            config,
        )
    }

    fn start_with_store(
        (version, updater): (Option<&str>, Option<Updater>),
        dir: Option<PathBuf>,
        open: impl FnOnce(&Path) -> Result<DeviceStore, String>,
        phone: Option<Phone>,
        join: Join,
        wake: Wake,
        config: WorkerConfig,
    ) -> (Self, Vec<Update>) {
        let mut updates = Vec::new();
        let store = match dir.as_deref().map(open) {
            Some(Ok(store)) => Some(store),
            Some(Err(problem)) => {
                updates.push(Update::Failed(problem));
                None
            }
            None => {
                updates.push(Update::Failed("This computer has no user data folder, so CrewCraft cannot save its enrollment.".to_owned()));
                None
            }
        };
        let remembered = store.as_ref().and(dir.as_deref()).and_then(read_last_email);
        let links = phone.as_ref().map_or_else(|| Arc::new(crate::loopback::open_link) as Browser, |phone| phone.browser.clone());
        let viewer = phone.is_none().then(|| Arc::new(crate::saved_file::view) as Viewer);
        let file_manager = phone.is_none().then(|| Arc::new(OwnFileManager) as Arc<dyn FileManager>);
        let (hardware, browser, files, sound) = match phone {
            Some(phone) => (Some(phone.keys), phone.browser, phone.files.map(FileDesk::new), phone.sound),
            None => (None, Arc::new(crate::loopback::open_browser) as Browser, None, None),
        };
        if files.is_some() {
            updates.push(Update::PicksFiles);
        }
        let devices = match sound {
            Some(phone) => Arc::new(PhoneDevices::new(phone, system_devices())),
            None => system_devices(),
        };
        let choice = dir.as_deref().map_or_else(|| Ok(DeviceChoice::default()), crate::sound_file::load);
        updates.extend(choice.as_ref().err().cloned().map(Update::Failed));
        let call_desk = Arc::new(CallDesk::new(devices, choice.unwrap_or_default()));
        let mut controller = Self {
            store,
            dir,
            join: Arc::new(Mutex::new(join)),
            joining: None,
            wake: wake.clone(),
            config,
            enrollment: None,
            worker: None,
            labels: BTreeMap::new(),
            names: BTreeMap::new(),
            teams: Vec::new(),
            hardware,
            browser,
            links,
            viewer,
            file_manager,
            saved: None,
            call_desk,
            looking: Vec::new(),
            ringer: None,
            voice: VoiceDesk::new(wake),
            no_ringer_told: Arc::default(),
            version: version.filter(|version| !version.is_empty()).map(str::to_owned),
            updater,
            package: None,
            look: None,
            installing: None,
            ends_for_update: false,
            _waits: None,
            certificate: None,
            access_sent: None,
            files,
            unsent: None,
            person: None,
            pace: Pace::default(),
            by_organization: false,
            enrolls_by_organization: false,
            tries_organization: None,
        };
        controller.wake_on_pictures();
        controller.by_organization = controller.dir.as_deref().is_some_and(signs_in_by_organization);
        updates.extend(controller.by_organization.then_some(Update::OrganizationSignIn(true)));
        let saved = controller.store.as_ref().map(|store| store.load(PROFILE));
        match saved {
            Some(Ok(device)) => {
                updates.extend(controller.use_device(&device));
                updates.extend(remembered.map(Update::LastEmail));
            }
            Some(Err(StoreError::NotFound)) | None => {
                updates.insert(0, Update::NeedsEnrollment);
                // Say before anyone enrolls that the enrollment could not be kept. The store stays open: the key
                // store may be unlocked by the time enrollment finishes, and a failed save is reported then.
                if let (Some(store), Some(dir)) = (&controller.store, controller.dir.as_deref())
                    && store.check_key_store(PROFILE) == Err(StoreError::KeyStoreUnavailable)
                {
                    updates.push(Update::Failed(no_key_store(dir)));
                }
            }
            Some(Err(error)) => {
                updates.push(Update::NeedsEnrollment);
                updates.push(Update::Failed(store_problem(error)));
            }
        }
        (controller, updates)
    }

    /// Open organization sign-in pages, and links, with `browser` from now on (tests). Applies to
    /// enrollments started after this call, and to the connection of a device enrolled after it.
    pub fn set_browser(&mut self, browser: Browser) {
        self.links = browser.clone();
        self.browser = browser;
    }

    /// Show libraries in `manager` from now on (tests).
    pub fn set_file_manager(&mut self, manager: Arc<dyn FileManager>) {
        self.file_manager = Some(manager);
    }

    /// Open saved files with `viewer` from now on (tests).
    pub fn set_viewer(&mut self, viewer: Viewer) {
        self.viewer = Some(viewer);
    }

    /// What the window calls `room`.
    fn called(&self, room: String) -> String {
        let named = || self.names.get(&room).map(|name| crewcraft_desktop_ui::full_name(&self.teams, &room, name));
        self.labels.get(&room).cloned().or_else(named).unwrap_or(room)
    }

    /// Open the file saved last, or its folder; what to say when that did not work.
    fn view_saved(&self, view: View) -> Vec<Update> {
        let (Some((path, open)), Some(viewer)) = (&self.saved, &self.viewer) else { return Vec::new() };
        let why = match viewer(path, if view == View::Open { *open } else { view }) {
            Ok(()) => return Vec::new(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !path.exists() => "It is no longer where it was saved",
            Err(_) => "It could not be opened",
        };
        vec![Update::Failed(format!("{why}: {}", path.display()))]
    }

    /// Use `devices` in the calls of a device enrolled after this call (tests).
    pub fn set_call_devices(&mut self, devices: Arc<dyn CallDevices>) {
        self.call_desk = Arc::new(CallDesk::new(devices, self.call_desk.choice()));
        self.wake_on_pictures();
    }

    /// Where the pictures of a call are, and whether there is a camera to offer here.
    pub fn call_stage(&self) -> (crewcraft_ui_model::CallStage, bool) {
        (self.call_desk.stage(), self.call_desk.devices().has_camera())
    }

    /// Whether a screen can be shared here.
    pub fn has_screens(&self) -> bool {
        self.call_desk.devices().has_screens()
    }

    fn wake_on_pictures(&self) {
        let wake = self.wake.clone();
        self.call_desk.stage().on_change(move || wake());
    }

    /// The microphone and speaker calls use here; `None` where the app does not choose them.
    pub fn sound_choice(&self) -> Option<DeviceChoice> {
        self.call_desk.devices().chosen_here().then(|| self.call_desk.choice())
    }

    /// Play the tone for `call`, or none.
    pub fn ring(&mut self, call: Option<u64>) {
        if self.ringer.as_ref().map(Ringer::call) == call {
            return;
        }
        self.ringer = call.map(|call| {
            let ((failed, looking), wake, told) = (mpsc::channel(), self.wake.clone(), self.no_ringer_told.clone());
            self.looking.push(looking);
            let speaker = self.call_desk.choice().speaker.map(|speaker| speaker.id);
            Ringer::start(self.call_desk.devices(), speaker, call, move |trouble| {
                // Said once: a computer with no speaker need not hear it at every call.
                if !told.swap(true, Ordering::Relaxed) {
                    let why = crate::sound_file::told(trouble);
                    let _ = failed.send(Update::Failed(format!("The tone for the call could not be played: {why}.")));
                    wake();
                }
            })
        });
    }

    /// Do what the voice messages need: fetch one to play, attach the one recorded, and tell the window.
    fn voice_steps(&mut self, steps: impl IntoIterator<Item = VoiceStep>) -> Vec<Update> {
        let mut updates = Vec::new();
        for step in steps {
            let done = match (step, &self.worker) {
                (VoiceStep::Tell(news), _) => {
                    updates.push(Update::Voice(news));
                    true
                }
                (VoiceStep::Fetch { file, size }, Some((worker, _))) => worker.send(Command::Preview { file, size }),
                (VoiceStep::Attach { room, name, file }, Some((worker, _))) => worker.attach_bytes(room, name, file),
                (_, None) => false,
            };
            if !done {
                updates.push(Update::SignedOut);
            }
        }
        updates
    }

    /// Look for devices or screens beside the window, because the system may take seconds to answer.
    fn look(&mut self, find: impl FnOnce(&dyn CallDevices) -> Update + Send + 'static) {
        let devices = self.call_desk.devices();
        let ((done, looking), wake) = (mpsc::channel(), self.wake.clone());
        let started = std::thread::Builder::new().name("crewcraft-look".into()).spawn(move || {
            let _ = done.send(find(&*devices));
            wake();
        });
        self.looking.extend(started.is_ok().then_some(looking));
    }

    /// Join from `link` on a short-lived thread, then start the enrollment `start` makes from the endpoint and code.
    fn join_then(
        &mut self,
        link: Zeroizing<String>,
        start: impl FnOnce(ServerEndpoint, EnrollmentCode, Wake) -> Started + Send + 'static,
    ) -> Vec<Update> {
        let (sender, receiver) = mpsc::channel();
        let (join, wake) = (self.join.clone(), self.wake.clone());
        let spawned = thread::Builder::new().name("crewcraft-join".into()).spawn(move || {
            let joined = join.lock().map_err(|_| "Enrollment could not start.".to_owned()).and_then(|join| (*join)(link.as_str()));
            let started = joined.and_then(|(endpoint, code)| start(endpoint, code, wake.clone()));
            if sender.send(started).is_ok() {
                wake();
            }
        });
        match spawned {
            Ok(_) => {
                self.joining = Some(receiver);
                Vec::new()
            }
            Err(_) => vec![Update::NeedsEnrollment, Update::Failed("Enrollment could not start.".to_owned())],
        }
    }

    fn key_source(&self) -> KeySource {
        match &self.hardware {
            Some(keys) => KeySource::Hardware { keys: keys.clone(), alias: new_alias(PROFILE) },
            None => KeySource::Software,
        }
    }

    /// Act on one window action.
    pub fn act(&mut self, action: Action) -> Vec<Update> {
        match action {
            Action::EnrollExternal { link } => {
                self.enrolls_by_organization = true;
                let (key, browser) = (self.key_source(), self.browser.clone());
                self.join_then(link, move |endpoint, code, wake| {
                    Enrollment::start_external(endpoint, code, &device_name(), key, browser, move || wake())
                        .map_err(|_| "Enrollment could not start.".to_owned())
                })
            }
            Action::Enroll { link, password } => {
                self.enrolls_by_organization = false;
                let key = self.key_source();
                self.join_then(link, move |endpoint, code, wake| {
                    Enrollment::start_with_key(endpoint, code, &device_name(), &password, MAX_CONFIRMATION_WINDOW, key, move || wake())
                        .map_err(|_| "Enrollment could not start.".to_owned())
                })
            }
            Action::ConfirmAuthenticator { code } => match &self.enrollment {
                Some((enrollment, _)) if enrollment.confirm(code.trim()) => Vec::new(),
                Some(_) => vec![Update::Failed("Type the six-digit code your authenticator shows now.".to_owned())],
                None => vec![Update::NeedsEnrollment],
            },
            Action::SignIn { email, password, code } => {
                let Some(credentials) = Credentials::new(&email, &password, code.trim()) else {
                    return vec![Update::Failed("Check the email address, the password and the six-digit code.".to_owned())];
                };
                self.tries_organization = Some(false);
                match &self.worker {
                    Some((worker, _)) if worker.sign_in(credentials) => Vec::new(),
                    _ => vec![Update::Failed("The connection to the server has stopped. Restart CrewCraft.".to_owned())],
                }
            }
            Action::SignInExternal { email } => {
                let email = email.trim();
                if !valid_email(email) {
                    return vec![Update::Failed("Type the email address this device is enrolled for.".to_owned())];
                }
                self.tries_organization = Some(true);
                match &self.worker {
                    Some((worker, _)) if worker.sign_in_external(email) => Vec::new(),
                    _ => vec![Update::Failed("The connection to the server has stopped. Restart CrewCraft.".to_owned())],
                }
            }
            Action::CancelSignIn => {
                if let Some((worker, _)) = &self.worker {
                    worker.cancel_sign_in();
                }
                if let Some((enrollment, _)) = &self.enrollment {
                    enrollment.cancel();
                }
                Vec::new()
            }
            Action::FindSoundDevices => {
                self.look(|devices| Update::SoundDevices(devices.list()));
                Vec::new()
            }
            Action::FindScreens => {
                self.look(|devices| Update::Screens(devices.screens(true)));
                Vec::new()
            }
            Action::UseSoundDevices(choice) => {
                let saved = self.dir.as_deref().map(|dir| crate::sound_file::save(dir, &choice));
                self.call_desk.choose(choice);
                saved.and_then(Result::err).map(Update::Failed).into_iter().collect()
            }
            Action::OpenLink { address } => match (self.links)(&address) {
                Ok(()) => Vec::new(),
                Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                    vec![Update::Failed(format!("CrewCraft opens only https links on this device. This one goes to {address}"))]
                }
                Err(_) => vec![Update::Failed(format!("The link could not be opened. It goes to {address}"))],
            },
            Action::OpenSaved => self.view_saved(View::Open),
            Action::ShowSaved => self.view_saved(View::Folder),
            Action::GetApp { link } => match (self.browser)(&link) {
                Ok(()) => Vec::new(),
                Err(_) => vec![Update::Failed(format!("The page could not be opened. Get the new version of CrewCraft at {link}"))],
            },
            Action::InstallApp => self.install_app(),
            Action::AttachPicture { room, name, picture } => match &self.worker {
                Some((worker, _)) if worker.attach_picture(room, name, picture) => Vec::new(),
                _ => vec![Update::SignedOut],
            },
            Action::Voice(ask) => {
                let step = self.voice.ask(&self.call_desk, ask);
                self.voice_steps(step)
            }
            Action::SendFeedback { mut feedback, picture } => {
                feedback.version = self.version.clone().unwrap_or_default();
                match &self.worker {
                    Some((worker, _)) if worker.send_feedback(feedback, picture) => Vec::new(),
                    _ => vec![Update::SignedOut],
                }
            }
            // `DesktopApp` shows the chooser itself, over its window.
            Action::ChooseFiles(wanted) => vec![Update::NoFileChooser(wanted)],
            Action::PickFiles { room, photos, most } => {
                let step = self.files.as_mut().and_then(|files| files.pick(room, None, photos, most));
                self.take_file_steps(step)
            }
            Action::PickForLibrary { room, put, photos } => {
                let most = if matches!(put, Put::New { .. }) { crewcraft_proto::push::MAX_ATTACHMENTS } else { 1 };
                let step = self.files.as_mut().and_then(|files| files.pick(room, Some(put), photos, most));
                self.take_file_steps(step)
            }
            Action::PickPicture => {
                let step = self.files.as_mut().and_then(FileDesk::pick_picture);
                self.take_file_steps(step)
            }
            // On a phone a file is saved to a place of the app's own first, then handed to the person (T429).
            Action::Room(Command::Save { file, size, name, to: None }) if self.files.is_some() => {
                match self.files.as_mut().map(|files| files.place(&name)) {
                    Some(Ok(place)) => self.act(Action::Room(Command::Save { file, size, name, to: Some(place) })),
                    _ => vec![Update::Failed("The phone has no room to save the file.".to_owned())],
                }
            }
            Action::Room(Command::MeetingFile { meeting, place, to: None }) if self.files.is_some() => {
                match self.files.as_mut().map(|files| files.place(&crewcraft_client_core::invitation::file_name(&meeting.title))) {
                    Some(Ok(to)) => self.act(Action::Room(Command::MeetingFile { meeting, place, to: Some(to) })),
                    _ => vec![Update::Failed("The phone has no room to save the file.".to_owned())],
                }
            }
            Action::Room(Command::SeriesFile { meeting, place, to: None }) if self.files.is_some() => {
                match self.files.as_mut().map(|files| files.place(&crewcraft_client_core::invitation::file_name(&meeting.title))) {
                    Some(Ok(to)) => self.act(Action::Room(Command::SeriesFile { meeting, place, to: Some(to) })),
                    _ => vec![Update::Failed("The phone has no room to save the file.".to_owned())],
                }
            }
            Action::Room(Command::GuestLobby(GuestCommand::SaveInvitation { invitation, to: None })) if self.files.is_some() => {
                match self.files.as_mut().map(|files| files.place(&crewcraft_client_core::invitation::mail_name(&invitation.meeting.title))) {
                    Some(Ok(to)) => self.act(Action::Room(Command::GuestLobby(GuestCommand::SaveInvitation { invitation, to: Some(to) }))),
                    _ => vec![Update::Failed("The phone has no room to save the file.".to_owned())],
                }
            }
            Action::Room(Command::AttendanceFile { title, attendance, to: None }) if self.files.is_some() => {
                match self.files.as_mut().map(|files| files.place(&crewcraft_desktop_ui::attendance_file_name(&title))) {
                    Some(Ok(to)) => self.act(Action::Room(Command::AttendanceFile { title, attendance, to: Some(to) })),
                    _ => vec![Update::Failed("The phone has no room to save the file.".to_owned())],
                }
            }
            Action::Room(Command::Library(library::Ask::OpenFolder { room, folder })) if self.file_manager.is_some() => {
                match (&self.worker, &self.file_manager) {
                    (Some((worker, _)), Some(manager)) if worker.open_folder(room, folder, manager.clone()) => Vec::new(),
                    _ => vec![Update::SignedOut],
                }
            }
            Action::Room(command) => match &self.worker {
                Some((worker, _)) if worker.send(command) => Vec::new(),
                _ => vec![Update::SignedOut],
            },
            Action::SignOut => {
                if let Some((worker, _)) = &self.worker {
                    worker.sign_out();
                }
                // Someone who signs out leaves nothing they wrote behind on this device.
                self.person = None;
                self.saved = None;
                self.voice.clear();
                if let Some(unsent) = &self.unsent {
                    unsent.clear();
                }
                vec![Update::SignedOut]
            }
        }
    }

    /// Put the package that is ready in this app's place (T599). It is checked and copied away from the window's own thread.
    fn install_app(&mut self) -> Vec<Update> {
        let (Some(updater), Some(package), None) = (&self.updater, &self.package, &self.installing) else { return Vec::new() };
        let (install, package, wake) = (updater.install.clone(), package.clone(), self.wake.clone());
        let (done, installing) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(install(&package).map_err(|error| error.to_string()));
            wake();
        });
        self.installing = Some(installing);
        Vec::new()
    }

    /// Whether the app is to end now, because its new version waits for that to start (T599). Says so once.
    pub fn ends_for_update(&mut self) -> bool {
        std::mem::take(&mut self.ends_for_update)
    }

    /// Everything the enrollment and the worker reported since the last call.
    pub fn poll(&mut self) -> Vec<Update> {
        let mut updates = Vec::new();
        if let Some(done) = self.installing.as_ref().and_then(|installing| installing.try_recv().ok()) {
            self.installing = None;
            match done {
                Ok(waits) => (self._waits, self.ends_for_update) = (waits, true),
                Err(problem) => {
                    updates.push(Update::AppPackage(self.package.is_some().then_some(AppPackage::Ready)));
                    updates.push(Update::Failed(format!("CrewCraft could not be updated: {problem}")));
                }
            }
        }
        self.looking.retain(|looking| match looking.try_recv() {
            Err(mpsc::TryRecvError::Empty) => true,
            found => {
                updates.extend(found);
                false
            }
        });
        if let Some(joining) = &self.joining {
            match joining.try_recv() {
                Ok(Ok(started)) => {
                    self.enrollment = Some(started);
                    self.joining = None;
                }
                Ok(Err(problem)) => {
                    updates.push(Update::NeedsEnrollment);
                    updates.push(Update::Failed(problem));
                    self.joining = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    updates.push(Update::NeedsEnrollment);
                    updates.push(Update::Failed("Enrollment could not start.".to_owned()));
                    self.joining = None;
                }
            }
        }
        let mut enrolled = None;
        if let Some((_, events)) = &self.enrollment {
            loop {
                match events.try_recv() {
                    Ok(EnrollmentEvent::ExistingAccount) => updates.push(Update::ExistingAccount),
                    Ok(EnrollmentEvent::AuthenticatorSetup(setup)) => {
                        updates.push(Update::AuthenticatorSetup { otpauth_uri: setup.otpauth_uri().to_owned() });
                    }
                    Ok(EnrollmentEvent::WaitingForBrowser) => updates.push(Update::WaitingForBrowser),
                    Ok(EnrollmentEvent::Enrolled(device)) => {
                        enrolled = Some(device);
                        break;
                    }
                    Ok(EnrollmentEvent::Failed(error)) => {
                        updates.push(Update::NeedsEnrollment);
                        updates.push(Update::Failed(enrollment_problem(error)));
                        self.enrollment = None;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        updates.push(Update::NeedsEnrollment);
                        self.enrollment = None;
                        break;
                    }
                }
            }
        }
        if let Some(device) = enrolled {
            self.enrollment = None;
            if let Some(store) = &self.store
                && let Err(error) = store.save(PROFILE, &device)
            {
                updates.push(Update::Failed(store_problem(error)));
            }
            // A new enrollment is a new device: a resume ticket from the old one would only be refused.
            if let Some(dir) = self.dir.as_deref() {
                crate::worker::TicketKeeper::clear(&TicketFile::new(dir));
            }
            // The person need not type the address this device was just enrolled for, now or at the next start (T428).
            let person = crate::service_cli::subject_name(device.certificate());
            if valid_email(&person) {
                if let Some(dir) = self.store.as_ref().and(self.dir.as_deref()) {
                    write_last_email(dir, &person);
                }
                updates.push(Update::LastEmail(person));
            }
            updates.extend(self.signs_in(self.enrolls_by_organization));
            updates.extend(self.use_device(&device));
        }
        // While a device that is enrolled already enrolls again, what its present connection reports waits: a session
        // that resumes or ends must not take the person off the enrollment (T417). A new enrollment replaces it.
        let mut way_worked = false;
        let enrolling = self.joining.is_some() || self.enrollment.is_some();
        if let Some((_, events)) = self.worker.as_ref().filter(|_| !enrolling) {
            loop {
                match events.try_recv() {
                    Ok(event) => {
                        if let (Event::SignedIn { email, .. }, Some(dir)) = (&event, self.dir.as_deref()) {
                            write_last_email(dir, email);
                        }
                        if let Event::Directs { labels, .. } = &event {
                            self.labels.clone_from(labels);
                        }
                        if let Event::Teams { teams, .. } = &event {
                            self.teams.clone_from(teams);
                        }
                        if let Event::RoomDetails { details, .. } = &event {
                            self.names = details.iter().map(|(room, (name, _))| (room.clone(), name.clone())).collect();
                        }
                        if let Event::CertificateEnds { runs_out, renewable } = event {
                            self.certificate = Some((runs_out, renewable));
                            continue;
                        }
                        let mut event = event;
                        if let Event::Preview { file, bytes } = &mut event
                            && let Some(news) = self.voice.fetched(&self.call_desk, *file, bytes)
                        {
                            updates.extend(news.into_iter().map(Update::Voice));
                            continue;
                        }
                        // The window is told which version is running, which the worker's event does not say.
                        if let Event::AppVersion(offer) = event {
                            updates.push(Update::AppVersion(newer_app(self.version.as_deref(), offer)));
                            continue;
                        }
                        if let Event::ServerLook(look) = event {
                            self.look = Some(look);
                            continue;
                        }
                        if let Event::AppPackage(news) = event {
                            let (package, told) = package_is(news);
                            self.package = package;
                            updates.push(Update::AppPackage(told));
                            continue;
                        }
                        if let Event::Saved { path, .. } | Event::MeetingFile { path } | Event::InvitationFile { path } = &event
                            && self.files.as_mut().is_some_and(|files| files.arrived(path))
                        {
                            continue;
                        }
                        let saved = match (&event, &self.viewer) {
                            (Event::Saved { path, opens }, Some(_)) => Some((path.clone(), *opens, View::Open)),
                            (Event::MeetingFile { path } | Event::InvitationFile { path }, Some(_)) => Some((path.clone(), true, View::OpenOwn)),
                            _ => None,
                        };
                        let signed_in = if let Event::SignedIn { email, .. } = &event { Some(email.clone()) } else { None };
                        let given_back = given_back(&event);
                        // The sentences made here that name a room.
                        updates.extend(worker_update(match event {
                            Event::PostFailed { room, text, problem } if problem != Problem::NotInRoom => {
                                Event::PostFailed { room: self.called(room), text, problem }
                            }
                            Event::ReplyFailed { room, parent, text, problem } => {
                                Event::ReplyFailed { room: self.called(room), parent, text, problem }
                            }
                            event => event,
                        }));
                        updates.extend(given_back);
                        if let Some((path, opens, open)) = saved {
                            updates.push(Update::FileSaved { name: file_name(&path), opens });
                            self.saved = Some((path, open));
                        }
                        if let Some(person) = signed_in {
                            way_worked = true;
                            let drafts = self.unsent.as_ref().map(|unsent| unsent.load(&person)).unwrap_or_default();
                            self.person = Some(person);
                            if !drafts.is_empty() {
                                updates.push(Update::Drafts(drafts));
                            }
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        updates.push(Update::SignedOut);
                        updates.push(Update::Failed("The connection to the server has stopped. Restart CrewCraft.".to_owned()));
                        self.worker = None;
                        break;
                    }
                }
            }
        }
        if way_worked && let Some(way) = self.tries_organization.take() {
            updates.extend(self.signs_in(way));
        }
        let spoken = self.voice.news();
        updates.extend(self.voice_steps(spoken));
        let steps = self.files.as_mut().map(FileDesk::poll).unwrap_or_default();
        updates.extend(self.take_file_steps(steps));
        // Looked at each time, so the days count down in an app that is left open (T242d).
        let now_secs = i64::try_from(wall_ms() / 1000).unwrap_or(i64::MAX);
        let access = self.certificate.and_then(|(runs_out, renewable)| access_ends(runs_out, renewable, now_secs));
        if self.access_sent != access {
            self.access_sent = access;
            updates.push(Update::Access(access));
        }
        updates
    }

    /// Carry out what the phone's pickers led to (task T429).
    fn take_file_steps(&self, steps: impl IntoIterator<Item = Step>) -> Vec<Update> {
        let mut updates = Vec::new();
        for step in steps {
            match step {
                Step::Say(sentence) => updates.push(Update::Failed(sentence)),
                Step::Kept(sentence) => updates.push(Update::Done(sentence)),
                Step::Picture(path) => {
                    if !self.worker.as_ref().is_some_and(|(worker, _)| worker.picture_copy(path.clone())) {
                        remove_copy(&path);
                        updates.push(Update::SignedOut);
                    }
                }
                Step::Send { room, put, files } => {
                    let (to, count) = (room.clone(), files.len());
                    updates.push(match put {
                        None => Update::Adding { room: to, files: count },
                        Some(Put::Share { share, seen }) => {
                            let ask = crewcraft_proto::library_shares::Ask::Save { share, seen, file: [0; 16] };
                            Update::Library(News::Share { ask, answer: Ok(crewcraft_ui_model::library::LinkAnswer::Sending) })
                        }
                        Some(_) => Update::Library(News::Adding { room: to, files: count }),
                    });
                    for path in files {
                        if !self.worker.as_ref().is_some_and(|(worker, _)| worker.send_copy(room.clone(), path.clone(), put)) {
                            remove_copy(&path);
                            updates.push(Update::SignedOut);
                        }
                    }
                }
            }
        }
        updates
    }

    /// Whether the phone is showing a picker or a sheet: nothing else tells the app when the person is done with it, so
    /// it must look again (task T429).
    pub fn waiting_for_files(&self) -> bool {
        self.files.as_ref().is_some_and(FileDesk::waiting)
    }

    /// Keep what `window` holds unsent for the next start, not at every key press but once a second, and at once in a
    /// `hurry`. Gives back when to look again, if something waits (task T435).
    pub fn keep_unsent(&mut self, window: &Window, hurry: bool) -> Option<Duration> {
        let (Some(unsent), Some(person)) = (&self.unsent, &self.person) else { return None };
        match self.pace.look(window.unsent_changes(), Instant::now(), hurry) {
            Ok(write) => {
                if write {
                    unsent.save(person, window.unsent_rooms());
                }
                None
            }
            Err(wait) => Some(wait),
        }
    }

    /// The person got in by this way: the form offers it from now on, also after a restart (T523).
    fn signs_in(&mut self, by_organization: bool) -> Option<Update> {
        if by_organization == self.by_organization {
            return None;
        }
        self.by_organization = by_organization;
        if let Some(dir) = self.store.as_ref().and(self.dir.as_deref()) {
            let path = dir.join(SIGN_IN_WAY_FILE);
            if by_organization {
                write_note(&path, BY_ORGANIZATION);
            } else {
                let _ = std::fs::remove_file(path);
            }
        }
        Some(Update::OrganizationSignIn(by_organization))
    }

    /// Start the worker for an enrolled device and show its sign-in screen.
    fn use_device(&mut self, device: &StoredDevice) -> Vec<Update> {
        let server = device.endpoint().address().to_owned();
        // The connection of this device says when its certificate runs out.
        self.certificate = None;
        // Without its key a sealed store keeps no unsent text either.
        self.person = None;
        self.unsent = match (&self.store, self.dir.as_deref()) {
            (Some(store), Some(dir)) => UnsentFile::new(dir, store, PROFILE, device.endpoint().fingerprint()).ok(),
            _ => None,
        };
        let identity = match device.identity() {
            Ok(identity) => identity,
            Err(error) => return vec![Update::NeedsEnrollment, Update::Failed(enrollment_problem(error))],
        };
        let wake = self.wake.clone();
        // The resume ticket (T240) is kept next to the saved device, so a restart can reopen the session without a
        // code; with nowhere to keep the device, it is kept in memory only.
        let installed = match (&self.store, self.dir.as_deref()) {
            // With a saved device, its certificate is also renewed before it runs out (T242b).
            (Some(store), Some(dir)) => Installed {
                keeper: Box::new(TicketFile::new(dir)),
                certificates: Box::new(SavedCertificate::new(store.clone(), PROFILE)),
                browser: self.browser.clone(),
                app: self.version.clone().map(|version| (std::env::consts::OS.to_owned(), version)),
                packages: self.updater.as_ref().map(|updater| updater.place.clone()),
                sound: Some(self.call_desk.clone()),
            },
            _ => Installed { sound: Some(self.call_desk.clone()), ..Installed::kept_nowhere() },
        };
        let started = Worker::start_installed(device.endpoint().clone(), identity, self.config, installed, move || wake());
        match started {
            Ok(worker) => {
                // Without it the window's own input still says that the person is there.
                let _ = worker.0.follow_use(crate::computer_use::LOOK, crate::computer_use::idle);
                self.worker = Some(worker);
                vec![Update::Enrolled { server }]
            }
            Err(_) => vec![Update::Enrolled { server }, Update::Failed("CrewCraft could not start its connection.".to_owned())],
        }
    }
}

/// The newer version's package once it is all there, and what the window is told of it (T599).
fn package_is(news: PackageNews) -> (Option<Package>, Option<AppPackage>) {
    match news {
        PackageNews::Coming(percent) => (None, Some(AppPackage::Coming(percent))),
        PackageNews::Ready(package) => (Some(package), Some(AppPackage::Ready)),
        PackageNews::Gone => (None, None),
    }
}

/// What the window is told about a newer version than `current`.
fn newer_app(current: Option<&str>, offer: Option<crewcraft_proto::app_update::Offer>) -> Option<crewcraft_desktop_ui::NewerApp> {
    let current = current?.to_owned();
    offer.map(|offer| crewcraft_desktop_ui::NewerApp { current, newest: offer.newest, required: offer.required, link: offer.link })
}

/// The text of a message that was not sent, for the box it was written in (task T436). A message to a room the person is no
/// longer in comes back through `worker_update`.
pub fn given_back(event: &Event) -> Option<Update> {
    let may_have_arrived = |problem: &Problem| matches!(problem, Problem::Lost(_) | Problem::Protocol);
    let (room, parent, text, problem) = match event {
        Event::EditFailed { room, target, text, problem } => {
            let (room, text, may_have_arrived) = (room.clone(), text.clone(), may_have_arrived(problem));
            return Some(Update::EditGivenBack { room, target: *target, text, may_have_arrived });
        }
        Event::PostFailed { problem: Problem::NotInRoom, .. } => return None,
        Event::PostFailed { room, text, problem } => (room, None, text, problem),
        Event::ReplyFailed { room, parent, text, problem } => (room, Some(*parent), text, problem),
        _ => return None,
    };
    let may_have_arrived = may_have_arrived(problem);
    (!text.is_empty()).then(|| Update::GivenBack { room: room.clone(), parent, text: text.clone(), may_have_arrived })
}

/// The name of a saved file, as the person sees it.
fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The window update for one worker event, if any.
pub fn worker_update(event: Event) -> Vec<Update> {
    match event {
        Event::Connected | Event::Posted { .. } | Event::Changed { .. } => Vec::new(),
        Event::Uploaded { room, file, name, size } => vec![Update::Uploaded { room, file: crewcraft_desktop_ui::FileChip { file, name, size } }],
        Event::Attachments { room, files } => vec![Update::Attachments {
            room,
            files: files
                .into_iter()
                .map(|(cursor, files)| {
                    (
                        cursor,
                        files.into_iter().map(|file| crewcraft_desktop_ui::FileChip { file: file.file, name: file.name, size: file.size }).collect(),
                    )
                })
                .collect(),
        }],
        Event::NotAdded { room } => vec![Update::NotAdded { room }],
        Event::Transfers(transfers) => vec![Update::Transfers(transfers)],
        Event::Saved { path, .. } => vec![Update::Done(format!("Saved to {}", path.display()))],
        Event::InvitationFile { path } => {
            vec![Update::Done(format!("Saved to {}. Open it in your mail program, look at it, and send it.", path.display()))]
        }
        Event::MeetingFile { path } => vec![Update::Done(format!("Saved to {}. It does not change when the meeting does.", path.display()))],
        Event::QuotesOffered(offered) => vec![Update::QuotesOffered(offered)],
        Event::MentionsOffered(offered) => vec![Update::MentionsOffered(offered)],
        Event::MentionsOnlyOffered(offered) => vec![Update::MentionsOnlyOffered(offered)],
        Event::Sections { offered, sections } => vec![Update::Sections { offered, sections }],
        Event::VersionsOffered(offered) => vec![Update::VersionsOffered(offered)],
        Event::Versions { room, target, answer } => vec![Update::Versions { room, target, answer }],
        Event::PresenceOffered(offered) => vec![Update::PresenceOffered(offered)],
        Event::Presence(presence) => vec![Update::Presence(presence)],
        Event::AdministrationOffered(offered) => vec![Update::AdministrationOffered(offered)],
        Event::LookOffered(offered) => vec![Update::LookOffered(offered)],
        Event::RulesOffered(offered) => vec![Update::RulesOffered(offered)],
        Event::GroupChangesOffered(offered) => vec![Update::GroupChangesOffered(offered)],
        Event::Barred(barred) => vec![Update::Barred(barred)],
        Event::ThemeRead(file) => vec![Update::ThemeRead(file)],
        Event::LogoRead(file) => vec![Update::LogoRead(file)],
        Event::Administered { act, answer } => vec![Update::Administered { act, answer }],
        Event::LookIntoOffered(offered) => vec![Update::LookIntoOffered(offered)],
        Event::ServiceLooks(looks) => vec![Update::ServiceLooks(looks)],
        Event::TeamsLike(offered) => vec![Update::TeamsLike(offered)],
        Event::Looked { ask, answer } => vec![Update::Looked { ask, answer }],
        Event::FilePagesOffered(offered) => vec![Update::FilePagesOffered(offered)],
        Event::Library(news) => vec![Update::Library(news)],
        Event::Stickers(news) => vec![Update::Stickers(news)],
        Event::Tabs(news) => vec![Update::Tabs(news)],
        Event::FilePage { ask, answer } => vec![Update::FilePage { ask, answer }],
        Event::FindOffered(offered) => vec![Update::FindOffered(offered)],
        Event::Found { ask, answer } => vec![Update::Found { ask, answer }],
        Event::PollsOffered(offered) => vec![Update::PollsOffered(offered)],
        Event::PollPosted(answer) => vec![Update::PollPosted(answer)],
        Event::Polls { room, polls } => vec![Update::Polls { room, polls }],
        Event::PollFailed(why) => vec![Update::PollFailed(why)],
        Event::LinkCards { room, cards } => vec![Update::LinkCards { room, cards }],
        Event::LaterOffered(offered) => vec![Update::LaterOffered(offered)],
        Event::RepeatsOffered(offered) => vec![Update::RepeatsOffered(offered)],
        Event::KeptForLater(answer) => vec![Update::KeptForLater(answer)],
        Event::Waiting(waiting) => vec![Update::Waiting(waiting)],
        Event::Suggestions(suggestions) => vec![Update::Suggestions(suggestions)],
        Event::WaitingFailed(why) => vec![Update::WaitingFailed(why)],
        Event::FeedbackOffered(offered) => vec![Update::FeedbackOffered(offered)],
        Event::FeedbackAnswered(answer) => vec![Update::FeedbackAnswered(answer)],
        Event::ReportsOffered(offered) => vec![Update::ReportsOffered(offered)],
        Event::Reported(answer) => vec![Update::Reported(answer)],
        Event::Reports(reports) => vec![Update::Reports(reports)],
        Event::ReportsFailed(why) => vec![Update::ReportsFailed(why)],
        Event::ReceiptsOffered(offered) => vec![Update::ReceiptsOffered(offered)],
        Event::Receipts { room, receipts } => vec![Update::Receipts { room, receipts }],
        Event::AbsencesOffered(offered) => vec![Update::AbsencesOffered(offered)],
        Event::AbsenceSet(answer) => vec![Update::AbsenceSet(answer)],
        Event::WorkHoursOffered(offered) => vec![Update::WorkHoursOffered(offered)],
        Event::WorkHours(all) => vec![Update::WorkHours(all)],
        Event::WorkHoursSet(answer) => vec![Update::WorkHoursSet(answer)],
        Event::DirectoryOffered(offered) => vec![Update::DirectoryOffered(offered)],
        Event::Directory { ask, answer } => vec![Update::Directory { ask, answer }],
        Event::PicturesOffered(offered) => vec![Update::PicturesOffered(offered)],
        Event::Pictures(people) => vec![Update::Pictures(people)],
        Event::Picture { person, bytes } => vec![Update::Picture { person, bytes }],
        Event::PictureSet(answer) => vec![Update::PictureSet(answer)],
        Event::WritingOffered(offered) => vec![Update::WritingOffered(offered)],
        Event::Writing { room, people } => vec![Update::Writing { room, people }],
        Event::StatusSet(answer) => vec![Update::StatusSet(answer)],
        Event::NotesOffered(offered) => vec![Update::NotesOffered(offered)],
        Event::Notes { meeting, answer } => vec![Update::Notes { meeting, answer }],
        Event::NotesSaved { meeting, answer } => vec![Update::NotesSaved { meeting, answer }],
        Event::SeriesOffered(offered) => vec![Update::SeriesOffered(offered)],
        Event::SeriesPlansOffered(offered) => vec![Update::SeriesPlansOffered(offered)],
        Event::FreeTimesOffered(offered) => vec![Update::FreeTimesOffered(offered)],
        Event::FreeTimes { ask, answer } => vec![Update::FreeTimes { ask, answer }],
        Event::AnswersOffered(offered) => vec![Update::AnswersOffered(offered)],
        Event::ProposedTimesOffered(offered) => vec![Update::ProposedTimesOffered(offered)],
        Event::Answers { act, answer } => vec![Update::Answers { act, answer }],
        Event::CallHoldOffered(offered) => vec![Update::CallHoldOffered(offered)],
        Event::CallGroupsOffered(offered) => vec![Update::CallGroupsOffered(offered)],
        Event::HeldCalls { calls, over } => vec![Update::HeldCalls { calls, over }],
        Event::VenuesOffered(offered) => vec![Update::VenuesOffered(offered)],
        Event::Venues { ask, answer } => vec![Update::Venues { ask, answer }],
        Event::Series { act, answer } => vec![Update::Series { act, answer }],
        Event::MeetingRolesOffered(offered) => vec![Update::MeetingRolesOffered(offered)],
        Event::MeetingRoles { meeting, answer, members } => vec![Update::MeetingRoles { meeting, answer, members }],
        Event::AttendanceOffered(offered) => vec![Update::AttendanceOffered(offered)],
        Event::Attendance { meeting, answer } => vec![Update::Attendance { meeting, answer }],
        Event::CallHistoryOffered(offered) => vec![Update::CallHistoryOffered(offered)],
        Event::PastCalls { missed, before, answer } => vec![Update::PastCalls { missed, before, answer }],
        Event::OwnDevicesOffered(offered) => vec![Update::OwnDevicesOffered(offered)],
        Event::OwnDevices(devices) => vec![Update::OwnDevices(devices)],
        Event::DeviceCodesOffered(offered) => vec![Update::DeviceCodesOffered(offered)],
        Event::DeviceInvited(answer) => vec![Update::DeviceInvited(answer)],
        Event::OwnDevicesFailed(reason) => vec![Update::OwnDevicesFailed(reason)],
        Event::Groups { room, groups } => vec![Update::Groups { room, groups }],
        Event::Mentionable { room, members } => vec![Update::Mentionable { room, members }],
        Event::MarksOffered(offered) => vec![Update::MarksOffered(offered)],
        Event::Marks { room, marks } => vec![Update::Marks { room, marks }],
        Event::Urgent { room, line } => vec![Update::Urgent { room, line }],
        Event::MarkBack { room, importance } => vec![Update::MarkBack { room, importance }],
        Event::ForwardOffered(offered) => vec![Update::ForwardOffered(offered)],
        Event::Origins { room, origins } => vec![Update::Origins { room, origins }],
        Event::Forwarded { from, cursor, to } => vec![Update::Forwarded { from, cursor, to }],
        Event::NotForwarded { from, cursor, to, reason } => vec![Update::NotForwarded { from, cursor, to, reason }],
        // `Controller::poll` takes these: it knows which version is running (`newer_app`), and the app how it looks.
        Event::AppVersion(_) | Event::AppPackage(_) | Event::ServerLook(_) | Event::CertificateEnds { .. } => Vec::new(),
        Event::Quotes { room, quotes } => vec![Update::Quotes { room, quotes }],
        Event::Threads { room, parents } => vec![Update::Threads { room, parents }],
        Event::AnyReaction(offered) => vec![Update::AnyReaction(offered)],
        Event::Reactions { room, reactions } => vec![Update::Reactions { room, reactions }],
        Event::Pin { room, pinned } => vec![Update::Pin { room, pinned }],
        Event::RoomSettings { room, settings } => vec![Update::RoomSettings { room, settings }],
        Event::SavedMessages { messages } => vec![Update::SavedMessages { messages }],
        Event::Archive { room, times } => vec![Update::Archive { room, times }],
        Event::Times { room, times } => vec![Update::Times { room, times }],
        Event::Continued { archive, room } => vec![Update::Continued { archive, room }],
        Event::CreateRoomsOffered(offered) => vec![Update::CreateRoomsOffered(offered)],
        Event::People { query, found } => vec![Update::People { query, found }],
        Event::RoomMade { room } => vec![Update::RoomMade { room }],
        Event::RoomNotMade { reason } => vec![Update::RoomNotMade { reason }],
        Event::RoomsAdded { rooms } => vec![Update::RoomsAdded { rooms }],
        Event::RoomsShown { rooms } => vec![Update::RoomsShown { rooms }],
        Event::RoomGone { room } => vec![Update::RoomGone { room }],
        Event::MembersOffered(offered) => vec![Update::MembersOffered(offered)],
        Event::Moderates { room, may } => vec![Update::Moderates { room, may }],
        Event::Posters { room, people } => vec![Update::Posters { room, people }],
        Event::Members { room, members } => vec![Update::Members { room, members }],
        Event::MembersFailed { room, reason } => vec![Update::MembersFailed { room, reason }],
        Event::MemberChanged { room, person, change } => vec![Update::MemberChanged { room, person, change }],
        Event::MemberNotChanged { room, person, change, reason } => vec![Update::MemberNotChanged { room, person, change, reason }],
        Event::Directs { offered, labels } => vec![Update::Directs { offered, labels }],
        Event::Teams { offered, teams } => vec![Update::Teams { offered, teams }],
        Event::SharedChannels { offered, channels } => vec![Update::SharedChannels { offered, channels }],
        Event::ChannelShared { room, team, on } => vec![Update::ChannelShared { room, team, on }],
        Event::ChannelNotShared { room, team, on, reason } => vec![Update::ChannelNotShared { room, team, on, reason }],
        Event::RoomDetails { offered, details } => vec![Update::RoomDetails { offered, details }],
        Event::ArchivedRooms { offered, rooms } => vec![Update::ArchivedRooms { offered, rooms }],
        Event::KeptRooms { offered, rooms } => vec![Update::KeptRooms { offered, rooms }],
        Event::Posting { offered, rules } => vec![Update::Posting { offered, rules }],
        Event::RoomDescribed { room, what } => vec![Update::RoomDescribed { room, what }],
        Event::RoomNotDescribed { room, what, reason } => vec![Update::RoomNotDescribed { room, what, reason }],
        Event::DirectOpened { room } => vec![Update::DirectOpened { room }],
        Event::DirectNotOpened { reason } => vec![Update::DirectNotOpened { reason }],
        Event::Meetings { from_ms, to_ms, now_ms, meetings, more } => vec![Update::Meetings { from_ms, to_ms, now_ms, meetings, more }],
        Event::MeetingSaved { meeting } => vec![Update::MeetingSaved { meeting }],
        Event::MeetingRefused { meeting, conflict, reason } => vec![Update::MeetingRefused { meeting, conflict, reason }],
        Event::GuestLobby(update) => vec![Update::GuestLobby(update)],
        Event::Continuations { room, lines } => vec![Update::Continuations { room, lines }],
        Event::Rung { room, call, by } => vec![Update::Rung { room, call, by }],
        Event::CallRing { person, outcome } => vec![Update::CallRing { person, outcome }],
        Event::Ring { room, call } => vec![Update::Ring { room, call }],
        Event::Calls { room, open, lines } => vec![Update::Calls { room, open, lines }],
        Event::CallGuests { room, guests } => vec![Update::CallGuests { room, guests }],
        Event::Files { files } => vec![Update::Files { files }],
        Event::Storage { used, quota } => vec![Update::Storage { used, quota }],
        Event::Preview { file, bytes } => vec![Update::Preview { file, bytes }],
        Event::InCall { room, call } => vec![Update::InCall { room, call: Some(call), reason: None }],
        Event::LeftCall { room, reason } => vec![Update::InCall { room, call: None, reason }],
        Event::CallSound(sound) => vec![Update::CallSound(sound)],
        Event::CallNow(now) => vec![Update::CallNow(now)],
        Event::CallPictures(pictures) => vec![Update::CallPictures(pictures)],
        Event::CallSecurity { room, call, kid, from } => vec![Update::CallSecurity { room, call, kid, from }],
        Event::SearchResults { query, hits } => vec![Update::SearchResults {
            query,
            results: hits
                .into_iter()
                .map(|hit| crewcraft_desktop_ui::SearchResult { room: hit.room, cursor: hit.cursor, author: hit.author, snippet: hit.snippet })
                .collect(),
        }],
        Event::SignedIn { email, rooms } => vec![Update::SignedIn { email, rooms }],
        Event::Activity { filter, snapshot } => vec![Update::Activity { filter, snapshot }],
        Event::ActivityFailed { problem, refresh } => vec![Update::ActivityFailed { text: problem.to_string(), refresh }],
        Event::ActivityReset => vec![Update::ActivityReset],
        Event::WaitingForBrowser => vec![Update::WaitingForBrowser],
        Event::Room { room, shown } => vec![Update::Snapshot { room, shown }],
        Event::Newest { room, line } => vec![Update::Newest { room, line }],
        Event::Mention { room, line } => vec![Update::Mention { room, line }],
        Event::Recovered { room } => vec![Update::Recovered { room }],
        Event::Gap { room, notice } => vec![Update::Gap { room, notice }],
        Event::Unloaded { room, ranges } => vec![Update::Unloaded { room, ranges }],
        Event::LoadedOlder { room, added } => vec![Update::LoadedOlder { room, added }],
        Event::LoadedAround { room, target, found } => vec![Update::LoadedAround { room, target, found }],
        Event::Unread { room, count } => vec![Update::Unread { room, unread: count }],
        Event::ReadState { room, state } => vec![Update::ReadState { room, unread: state.unread }],
        Event::MarkedUnread { room } => vec![Update::MarkedUnread { room }],
        // The window already said the room is gone; what was typed goes back where it was typed.
        Event::PostFailed { room, text, problem: Problem::NotInRoom } => vec![Update::Unsent { room, text }],
        Event::EditFailed { problem, .. } => vec![Update::Failed(format!("The new wording of your message was not saved: {problem}"))],
        Event::PostFailed { room, problem, .. } | Event::ReplyFailed { room, problem, .. } => {
            vec![Update::Failed(format!("A message to {room} was not sent: {problem}"))]
        }
        Event::Failed(problem) => vec![Update::Failed(problem.to_string())],
        Event::SignedOut => vec![Update::SignedOut],
        Event::Disconnected => vec![Update::SignedOut, Update::Failed("The connection was lost. Sign in again.".to_owned())],
        Event::SessionEnded => vec![Update::SignedOut, Update::Failed("Your session has ended. Sign in again.".to_owned())],
    }
}

/// What to tell the person when enrollment fails.
pub fn enrollment_problem(error: DeviceError) -> String {
    use crate::bootstrap_transport::BootstrapTransportError as Transport;
    use crate::enroll_client::EnrollmentError as Exchange;
    match error {
        DeviceError::Bootstrap(Transport::Endpoint(_) | Transport::Connection(_)) => {
            "The server could not be reached, or it did not prove it is the server in the invitation.".to_owned()
        }
        DeviceError::Bootstrap(Transport::ConfirmationWindow) | DeviceError::Enrollment(Exchange::PromptCancelled) => {
            "Enrollment took too long. Ask for a new invitation if this one has expired.".to_owned()
        }
        // The two answers of an enrollment through the provider come before the general refusals (task T611i).
        DeviceError::Enrollment(Exchange::WrongPath) => {
            "This server enrolls the other way: with your organization's sign-in, or with a password. Use the other button.".to_owned()
        }
        DeviceError::Enrollment(Exchange::ConfirmRefused(ERR_EXTERNAL_REFUSED)) => {
            "Your organization's sign-in did not match this invitation, or you do not have access to this chat. Ask your \
             administrator."
                .to_owned()
        }
        DeviceError::Enrollment(Exchange::ConfirmRefused(ERR_HAS_ACCOUNT)) => {
            "You have an account on this server already. To add this device, choose \"Add another device\" under \"Your devices\" on \
             a device you use, or ask your administrator for an invitation."
                .to_owned()
        }
        // Someone who has an account here, and wrong tries (task T418b).
        DeviceError::Enrollment(Exchange::ConfirmRefused(ERR_NOT_CONFIRMED)) => {
            "The password or the code did not match your account on this server. Start again with the invitation: it still works.".to_owned()
        }
        DeviceError::Enrollment(Exchange::SetupRefused(ERR_RATE_LIMITED) | Exchange::ConfirmRefused(ERR_RATE_LIMITED)) => {
            "Too many tries. Wait a little, then start again with the invitation.".to_owned()
        }
        DeviceError::Enrollment(Exchange::SetupRefused(_)) => {
            "The server refused the invitation. It may have expired or already been used.".to_owned()
        }
        DeviceError::Enrollment(Exchange::ConfirmRefused(_)) => {
            "The server refused that authenticator code. Start again with the invitation.".to_owned()
        }
        DeviceError::Enrollment(Exchange::Browser(problem)) => match problem {
            BrowserProblem::Cancelled => "Enrollment cancelled.".to_owned(),
            BrowserProblem::TimedOut => "The sign-in in the browser was not finished in time. Try again.".to_owned(),
            BrowserProblem::ProviderRefused => "The sign-in page did not sign you in. Try again.".to_owned(),
            BrowserProblem::Browser | BrowserProblem::NoRedirect => "The browser could not be used for the sign-in.".to_owned(),
        },
        DeviceError::Enrollment(Exchange::ConfirmationUnknown(_)) => {
            "The connection dropped while the server confirmed the code. Ask your administrator whether this device was enrolled.".to_owned()
        }
        _ => "Enrollment failed. Ask your administrator for a new invitation.".to_owned(),
    }
}

/// What to tell the person when the saved enrollment cannot be read or written.
pub fn store_problem(error: StoreError) -> String {
    match error {
        StoreError::Permissions => "The saved enrollment's folder or file can be read by other users, so CrewCraft will not use it.".to_owned(),
        StoreError::Corrupt | StoreError::TooLarge => "The saved enrollment is damaged. Enroll this device again.".to_owned(),
        StoreError::NotFound => "No enrollment is saved on this device.".to_owned(),
        StoreError::KeyStoreUnavailable => "CrewCraft could not reach this device's key store, which holds the key to its saved \
                                            enrollment. Unlock or start the key store, then restart CrewCraft."
            .to_owned(),
        StoreError::KeyMissing => "The key to the saved enrollment is not in this device's key store (it was removed, or the \
                                   files came from another computer or user). Enroll this device again."
            .to_owned(),
        StoreError::Sealed => format!(
            "The saved enrollment is sealed with a key from the key store, but CrewCraft is set to keep it in a plain file \
             ({PLAIN_RECORD_SETTING}). Remove that setting, or enroll this device again."
        ),
        StoreError::KeyKind => "The saved enrollment was made for a different kind of key store. Enroll this device again.".to_owned(),
        StoreError::InvalidName | StoreError::Io(_) => "CrewCraft could not read or write its saved enrollment.".to_owned(),
    }
}

/// What to tell the person when the data folder `dir` has no key store to seal the enrollment with.
pub fn no_key_store(dir: &Path) -> String {
    if cfg!(target_os = "android") {
        // The device key lives in the Android Keystore (T403); without it there is nowhere safe to make one.
        return "CrewCraft could not reach this phone's key store (the Android Keystore), so it cannot make a device key or keep \
                an enrollment. Restart the phone and try again."
            .to_owned();
    }
    if cfg!(target_os = "ios") {
        // The device key lives in the Secure Enclave and the app's Keychain (T422).
        return "CrewCraft could not reach this iPhone's Keychain, so it cannot make a device key or keep an enrollment. Restart \
                the iPhone and try again."
            .to_owned();
    }
    format!(
        "This computer has no key store CrewCraft can use (on Linux, a Secret Service such as GNOME Keyring or KWallet), so it \
         cannot keep its enrollment sealed and will not save it. Start or unlock the key store, then restart CrewCraft. To keep \
         the enrollment in a file protected only by its permissions instead, create an empty file named {PLAIN_RECORD_SETTING} \
         in {}.",
        dir.display()
    )
}

/// The eframe app: the window plus the controller, the tray icon (`crate::tray`) and the system's notifications
/// (`crate::notices`).
pub struct DesktopApp {
    window: Window,
    controller: Controller,
    status: crate::tray::TrayStatus,
    badge: crate::badge::Badge,
    tray: TraySlot,
    wake: crate::tray::Wake,
    notices: crate::notices::Notices,
    /// The entry that starts CrewCraft when the person signs in to the computer (T355); `None` until the tray is
    /// started, and where this system has no such entry.
    autostart: Option<crewcraft_autostart::Autostart>,
    /// Whether it does; `None` where the tray's menu does not offer it.
    starts_with_system: Option<bool>,
    /// The data folder, where the quiet hours are kept (T444); `None` on a phone, which shows no notifications yet.
    quiet_dir: Option<PathBuf>,
    /// The data folder, where the colors the person chose are kept (T470).
    colors_dir: Option<PathBuf>,
    /// How the organization wants the app to look, as far as the server said so, also in an earlier run (T653).
    server_look: ServerLook,
    /// Whether the window had the focus at the last look (`follow_device`).
    focused: Option<bool>,
    /// How this computer is set to show programs: Linux says it later, from another thread.
    device: (std::sync::mpsc::Sender<Device>, std::sync::mpsc::Receiver<Device>),
    /// What later starts of CrewCraft were opened with (T499); `None` on a phone, which starts an app once.
    later_starts: Option<Receiver<String>>,
    /// When the window was last drawn, by egui's clock and by the computer's.
    drawn: (f64, Instant),
    /// The computer's file chooser (T585).
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    chooser: crate::file_chooser::FileChooser,
}

/// The tray, started on the first frame (its event loop must already run on Windows and macOS).
enum TraySlot {
    NotStarted,
    Running(Box<crate::tray::Tray>),
    Unavailable,
}

impl DesktopApp {
    /// Whether the phone's back button left the app, since the last call (T411).
    pub fn take_leaving(&mut self) -> bool {
        self.window.take_leaving()
    }

    /// Whether the camera is on in the call this app is in.
    pub fn camera_on(&self) -> bool {
        self.window.camera_on() == Some(true)
    }

    /// Open what the `crewcraft://` link the app was opened with leads to: a room or a message (T498), or the enrollment
    /// form filled with an invitation (`opened_with_link`). False if the text is neither.
    pub fn open_link(&mut self, text: &str) -> bool {
        if self.window.open_place(text.trim()) {
            return true;
        }
        match opened_with_link(text) {
            Some(update) => {
                self.window.apply(update);
                true
            }
            None => false,
        }
    }

    /// The app with its enrollment in the platform's data folder (`data_dir`).
    pub fn new(context: &eframe::egui::Context, join: Join) -> Self {
        Self::with_data_dir(context, join, data_dir())
    }

    /// Open each link that a later start of CrewCraft was opened with, and show the window for it (`second_start`).
    pub fn listen(&mut self, context: &eframe::egui::Context, running: &crate::second_start::Running) {
        let repaint = context.clone();
        self.later_starts = Some(running.later_starts(move || repaint.request_repaint()));
    }

    fn run_later_starts(&mut self, context: &eframe::egui::Context) {
        let Some(starts) = self.later_starts.take() else { return };
        for link in starts.try_iter() {
            self.open_link(&link);
            show_window(context);
        }
        self.later_starts = Some(starts);
    }

    /// The app with its enrollment in `dir`: on Android, a folder in the app's private storage (T401).
    pub fn with_data_dir(context: &eframe::egui::Context, join: Join, dir: Option<PathBuf>) -> Self {
        let folder = dir.clone();
        let quiet_dir = dir.clone().filter(|_| cfg!(not(any(target_os = "android", target_os = "ios"))));
        let not_updated = dir.as_deref().and_then(crate::app_install::not_updated);
        let mut app = Self::with_controller(context, folder, |wake| Controller::start(dir, join, wake, WorkerConfig::default()));
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        app.apply(Update::ChoosesFiles);
        if let Some(dir) = quiet_dir {
            if let Err(problem) = crate::quiet_file::start(&mut app.window, &dir) {
                app.apply(Update::Failed(problem));
            }
            app.quiet_dir = Some(dir);
        }
        if let Some(why) = not_updated {
            app.apply(Update::NotUpdated(why));
        }
        app
    }

    /// Whether the app is waiting for the person on an organization's sign-in page in the browser.
    pub fn waiting_for_browser(&self) -> bool {
        self.window.waiting_for_browser()
    }

    /// Stop waiting for that page, as the window's Cancel button does.
    pub fn cancel_browser(&mut self) {
        for update in self.controller.act(Action::CancelSignIn) {
            self.apply(update);
        }
    }

    /// The app on a phone, with its enrollment in `dir` and its device key in the phone's hardware key store (the
    /// Android Keystore, T403).
    pub fn with_phone(context: &eframe::egui::Context, join: Join, dir: Option<PathBuf>, phone: Phone) -> Self {
        let folder = dir.clone();
        Self::with_controller(context, folder, |wake| Controller::start_phone(dir, phone, join, wake, WorkerConfig::default()))
    }

    /// Draw everything as the phone or computer is set to show programs, except what the person chose here (T583, T584).
    pub fn device_is(&mut self, context: &eframe::egui::Context, device: Device) {
        self.window.set_device(context, device);
    }

    /// The settings can only have changed while the person was in another window.
    fn follow_device(&mut self, context: &eframe::egui::Context) {
        let focused = context.input(|input| input.focused);
        if self.focused != Some(focused) {
            self.focused = Some(focused);
            // On a phone the shell does this.
            let (tell, wake) = (self.device.0.clone(), context.clone());
            crate::device_look::read(move |device| {
                let _ = tell.send(device);
                wake.request_repaint();
            });
        }
        while let Ok(device) = self.device.1.try_recv() {
            self.device_is(context, device);
        }
    }

    /// Where the About dialog gets the package's license files from (T471): beside the program, unless a phone says otherwise.
    pub fn read_package_with(&mut self, read: crewcraft_desktop_ui::licenses::ReadFile) {
        self.window.offer_about(about_version(), read);
    }

    fn with_controller(context: &eframe::egui::Context, dir: Option<PathBuf>, start: impl FnOnce(Wake) -> (Controller, Vec<Update>)) -> Self {
        context.set_fonts(crewcraft_desktop_ui::fonts());
        crate::device_fonts::find_emoji_font(context);
        let (appearance, mut problems) = load_appearance(dir.as_deref());
        let choice = dir.as_deref().map(crate::colors_file::load).transpose().unwrap_or_else(|problem| {
            problems.push(problem);
            None
        });
        let choice = choice.unwrap_or_default();
        appearance.chosen(&choice).install(context);
        let repaint = context.clone();
        let wake: Wake = Arc::new(move || repaint.request_repaint());
        let (controller, updates) = start(wake);
        let tray_repaint = context.clone();
        let tray_wake: crate::tray::Wake = Arc::new(move || tray_repaint.request_repaint());
        let mut app = Self {
            window: Window::new(),
            controller,
            status: crate::tray::TrayStatus::default(),
            badge: crate::badge::Badge::default(),
            tray: TraySlot::NotStarted,
            notices: crate::notices::Notices::new(tray_wake.clone()),
            wake: tray_wake,
            autostart: None,
            starts_with_system: None,
            quiet_dir: None,
            server_look: dir.as_deref().map(crate::look_file::load).unwrap_or_default(),
            colors_dir: dir,
            focused: None,
            device: std::sync::mpsc::channel(),
            later_starts: None,
            drawn: (0.0, Instant::now()),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            chooser: crate::file_chooser::FileChooser::default(),
        };
        app.window.set_title(appearance.title());
        app.window.set_logo(app.server_look.logo.as_deref());
        let (stage, has_camera) = app.controller.call_stage();
        app.window.set_call_stage(stage, has_camera);
        if cfg!(not(any(target_os = "android", target_os = "ios"))) {
            app.window.offer_call_window(call_window_offer());
        }
        if app.controller.has_screens() {
            app.window.offer_screens();
        }
        if let Some(choice) = app.controller.sound_choice() {
            app.window.set_sound_choice(choice);
        }
        app.window.offer_voice();
        app.window.set_clock(crate::local_clock::clock());
        app.window.offer_colors(appearance, choice);
        app.read_package_with(Box::new(crate::license_files::read));
        for update in updates {
            app.apply(update);
        }
        // After the start-up updates, which may change the screen and so clear the notice.
        if !problems.is_empty() {
            app.apply(Update::Failed(problems.join(" ")));
        }
        app
    }

    /// Attach what the person chose in the computer's file chooser (T585).
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn take_chosen_files(&mut self) {
        use crate::file_chooser::Chosen;
        for (wanted, chosen) in self.chooser.answers() {
            match chosen {
                Chosen::Files(files) => self.apply(Update::FilesChosen { wanted, files }),
                Chosen::Nothing => {}
                Chosen::Unavailable => self.apply(Update::NoFileChooser(wanted)),
            }
        }
    }

    /// Show `update` in the window, and in the tray's status.
    fn apply(&mut self, update: Update) {
        // The window forgets what was written when the session ends.
        if update == Update::SignedOut {
            self.controller.keep_unsent(&self.window, true);
        }
        self.status.observe(&update);
        self.window.apply(update);
    }

    /// Start the tray on the first frame, show the status, and carry out what was chosen in its menu.
    fn run_tray(&mut self, context: &eframe::egui::Context) {
        // Put the icon back when the desktop lost it: the person may have nothing else to open a hidden window with.
        if matches!(&self.tray, TraySlot::Running(tray) if tray.is_gone()) {
            self.tray = TraySlot::NotStarted;
        }
        if matches!(self.tray, TraySlot::NotStarted) {
            // The menu offers starting with the system only where its entry can be read.
            self.autostart = crewcraft_autostart::Autostart::for_this_app().ok();
            self.starts_with_system = self.autostart.as_ref().and_then(|autostart| autostart.is_on().ok());
            self.tray = match crate::tray::start(self.wake.clone(), self.tray_menu()) {
                Ok(tray) => TraySlot::Running(Box::new(tray)),
                Err(reason) => {
                    eprintln!("crewcraft: no tray icon: {reason}");
                    TraySlot::Unavailable
                }
            };
        }
        let menu = self.tray_menu();
        let TraySlot::Running(tray) = &mut self.tray else {
            return;
        };
        tray.show(&self.status);
        tray.set_menu(&menu);
        let mut problem = None;
        for action in tray.poll() {
            match action {
                crate::tray::TrayAction::Open => show_window(context),
                crate::tray::TrayAction::StartWithSystem => {
                    let Some(autostart) = &self.autostart else {
                        continue;
                    };
                    // The menu shows what is set now, also when the change failed.
                    match autostart.toggle() {
                        Ok(on) => self.starts_with_system = Some(on),
                        Err(reason) => {
                            self.starts_with_system = Some(autostart.is_on().unwrap_or(false));
                            problem = Some(format!("Starting CrewCraft when you sign in to this computer could not be changed: {reason}"));
                        }
                    }
                }
                crate::tray::TrayAction::MuteSounds => {
                    self.window.toggle_sounds();
                    // The window may be hidden and drawn no more: its next frame saves the choice and checks the item.
                    context.request_repaint();
                }
                crate::tray::TrayAction::Update => {
                    self.window.update_app();
                    show_window(context);
                }
                crate::tray::TrayAction::Exit => context.send_viewport_cmd(eframe::egui::ViewportCommand::Close),
            }
        }
        if let Some(problem) = problem {
            self.apply(Update::Failed(problem));
        }
    }

    fn tray_menu(&self) -> crate::tray::Menu {
        let version = self.window.newer_version().map_or_else(|| (about_version(), false), |newest| (format!("Update to {newest}"), true));
        crate::tray::Menu { sounds_muted: self.window.sounds_muted(), start_with_system: self.starts_with_system, version: Some(version) }
    }

    /// Show the notifications the window asks for, and open the room of each one the person chose (T348). A room
    /// that has left the list since (signed out, left, hidden) is not opened, and the window is left where it is.
    fn run_notices(&mut self, context: &eframe::egui::Context) {
        let heard = self.notices.run(self.window.take_notifications(), self.window.sounds_muted() == Some(true));
        if let Some(reason) = heard.unavailable {
            self.window.no_notifications(&reason);
        }
        for room in heard.chosen {
            if self.window.open_notified(&room) {
                show_window(context);
            }
        }
    }

    /// Tell the window what the worker, the enrollment and later starts of the app have.
    fn take_news(&mut self, context: &eframe::egui::Context) {
        for update in self.controller.poll() {
            self.apply(update);
        }
        if let Some(look) = self.controller.look.take() {
            self.look_is(context, *look);
        }
        if self.controller.ends_for_update() {
            self.controller.keep_unsent(&self.window, true);
            context.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
        }
        self.run_later_starts(context);
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        self.take_chosen_files();
    }

    /// Look as the organization wants it, now and the next time (T653). What the person chose goes before that.
    fn look_is(&mut self, context: &eframe::egui::Context, look: ServerLook) {
        if look == self.server_look {
            return;
        }
        let dir = self.colors_dir.as_deref();
        let (appearance, mut problems) = appearance_with(dir, &look);
        problems.extend(dir.and_then(|dir| crate::look_file::keep(dir, &look).err()));
        self.window.set_logo(look.logo.as_deref());
        self.server_look = look;
        self.window.give_look(context, appearance);
        if !problems.is_empty() {
            self.apply(Update::Failed(problems.join(" ")));
        }
    }

    /// Do what the window asks for, and show what it says outside it. `leaving` when the app may be ended next.
    fn act_on_window(&mut self, context: &eframe::egui::Context, frame: &mut eframe::Frame, leaving: bool) {
        for action in self.window.take_actions() {
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if let Action::ChooseFiles(wanted) = action {
                self.chooser.show(wanted, frame, context);
                continue;
            }
            for update in self.controller.act(action) {
                self.apply(update);
            }
        }
        if self.controller.waiting_for_files() {
            context.request_repaint_after(LOOK_FOR_FILES);
        }
        if let Some(wait) = self.controller.keep_unsent(&self.window, leaving) {
            context.request_repaint_after(wait);
        }
        if let Some(dir) = &self.quiet_dir
            && let Err(problem) = crate::quiet_file::keep(&mut self.window, dir)
        {
            self.apply(Update::Failed(problem));
        }
        if let Some(dir) = &self.colors_dir
            && let Err(problem) = crate::colors_file::keep(&mut self.window, dir)
        {
            self.apply(Update::Failed(problem));
        }
        let unread = self.window.unread();
        self.status.set_unread(unread);
        // A phone has no title, and puts a count on its icon only through the system's notifications.
        if cfg!(not(any(target_os = "android", target_os = "ios"))) && self.badge.show(context, unread) {
            crate::badge::on_taskbar(frame, unread);
        }
        self.run_tray(context);
        self.run_notices(context);
        self.controller.ring(self.window.ringing());
    }
}

/// The icon of the call's own window, and whether that window can stay above others.
fn call_window_offer() -> CallWindowOffer {
    const SIDE: u32 = 64;
    let icon = crate::tray::icon_rgba(SIDE).map(|rgba| Arc::new(eframe::egui::IconData { rgba, width: SIDE, height: SIDE }));
    // Wayland lets no app say so; the window is a Wayland one where these name a compositor.
    let wayland = ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"].into_iter().any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    CallWindowOffer { icon, stays_on_top: !(cfg!(target_os = "linux") && wayland) }
}

/// Bring the window back from the tray or the taskbar and give it the keyboard.
fn show_window(context: &eframe::egui::Context) {
    context.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(true));
    context.send_viewport_cmd(eframe::egui::ViewportCommand::Minimized(false));
    context.send_viewport_cmd(eframe::egui::ViewportCommand::Focus);
}

/// How often to look whether the person is done with the phone's picker.
const LOOK_FOR_FILES: std::time::Duration = std::time::Duration::from_millis(250);

impl eframe::App for DesktopApp {
    /// eframe calls this before each frame, and alone while the window is not to be seen (minimized, or behind another
    /// one): nothing is drawn then, and the app goes on with everything else.
    fn logic(&mut self, context: &eframe::egui::Context, frame: &mut eframe::Frame) {
        // A frame has a time of its own, which its later passes share; without one the time is that of the last frame.
        let time = context.input(|input| input.time);
        if time != self.drawn.0 || context.current_pass_index() > 0 {
            return;
        }
        self.window.out_of_sight();
        self.take_news(context);
        self.window.undrawn(context, time + self.drawn.1.elapsed().as_secs_f64());
        self.act_on_window(context, frame, true);
    }

    fn ui(&mut self, ui: &mut eframe::egui::Ui, frame: &mut eframe::Frame) {
        let context = ui.ctx().clone();
        self.drawn = (context.input(|input| input.time), Instant::now());
        self.take_news(&context);
        self.follow_device(&context);
        self.window.ui(ui);
        // An app nobody looks at may be ended by the phone, or closed.
        let leaving = context.input(|input| !input.focused || input.viewport().close_requested());
        self.act_on_window(&context, frame, leaving);
    }
}
