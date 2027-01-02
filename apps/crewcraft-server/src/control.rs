//! The local control channel: `invite`, `room`, `add-member`, `health` and the service account commands while `serve`
//! runs (Unix). Tasks T238, T241, T620c, T620e.
//!
//! Owns: the control socket in the data directory (`control.sock`): creating it owner-only, replacing one a crash left
//! behind, removing it when serving stops; the small framed request/response format spoken over it; and applying a
//! request to the running server's live account store and room journal, under the same locks the device sessions use,
//! so a change is durable and visible to clients at once. Also the command's side: finding a server that answers, and
//! sending it a request.
//! Does not own: what the commands do (`lab_admin::invite`, `DurableServer`, `health`), how an invitation is shown or written
//! (`main`), the state directory lock (`lab_state`).
//!
//! Who may connect: only the account the server runs as (and the superuser, who can read the data directory anyway).
//! The data directory must be private (0700; `LabState::open` refuses anything else), the socket is created inside it
//! and made 0600, and the socket must belong to the directory's owner. Connecting needs search permission on the
//! directory and write permission on the socket, so the kernel refuses every other account before a byte is read. The
//! standard library has no stable way to read the peer's credentials, so the server does not check them itself: the
//! file permissions are the whole gate.
//!
//! Wire format, both ways: `frame = length:u32 (big-endian, 1..=MAX_FRAME) payload`, and
//! `payload = count:u8 (1..=MAX_FIELDS), then count times (length:u16 big-endian, UTF-8 bytes)`. A request's first
//! field is `VERSION`. One exchange per connection, inside `EXCHANGE_TIMEOUT`:
//!
//! - `[VERSION, "room", owner, name]` is answered `["ok", slug]`;
//! - `[VERSION, "remove-member", room, owner, member]` is answered `["ok", "changed"]` or `["ok", "already so"]`, and `[VERSION,
//!   "list", which, of, after]` `["list", lines, "more" or "all"]`, the lines of a `room_admin::List` after the one that starts
//!   with `after`, at most `DEVICE_LINES_BYTES` of them: `which` is `people`, `rooms`, `rooms-direct`, `room-members`,
//!   `groups`, `group`, `directory`, `usage`, `kept` or `rules`, and `of` a person, a room, a group, a number of days or empty (tasks T507, T520, T522);
//! - `[VERSION, "group", "add" or "remove", group, person]` is answered `["ok", "changed"]` or `["ok", "already so"]` (task
//!   T520);
//! - `[VERSION, "erase-files"]` is answered `["erased", how many]`, and `[VERSION, "erase-journal", length and number of records of the
//!   journal that was read, its SHA-256, the new one's, how many messages]` is answered `["ok"]` once the server goes on in
//!   the new journal, which the command left in the data directory (`erase`, task T578);
//! - `[VERSION, "retention", room or empty, days, "forever" or "server"]`, `[VERSION, "hold", case, "person", "room" or
//!   "everything", which]` and `[VERSION, "hold-end", case]` are answered the same way (task T577);
//! - `[VERSION, "rule", what, for whom]` is answered the same way, in the words of `rules_admin` (task T656);
//! - `[VERSION, "person-detail", person, field, text]` is answered the same way (task T560), and so is
//!   `[VERSION, "person-picture", person, "off"]` (task T561);
//! - `[VERSION, "add-member", room, owner, member]` is answered `["ok"]`;
//! - `[VERSION, "health"]` is answered `["health", report, refusals, not-shown]`: the server's checks as JSON
//!   (`health::Report`), and service accounts' refused requests as JSON with the number of services that did not fit
//!   (task T620j, `service_refusals::Shown`);
//! - `[VERSION, "invite", email]` is answered `["code", email, code]`; the command shows or writes the code and
//!   answers `["shown"]` (anything else, or silence, withdraws the invitation, as a failed display does offline),
//!   and the server ends with `["ok"]`;
//! - `[VERSION, "joining-make", days, domains with a space between]` is answered as `invite` is, with whom the link is for
//!   in place of the email; `[VERSION, "joining-show"]` is answered `["ok", sentence]`, and `[VERSION, "joining-end"]`
//!   `["ok", "changed"]` or `["ok", "already so"]` (task T637);
//! - `[VERSION, "service-create", name]` is answered `["ok"]` (task T620c), and `[VERSION, "service-remove", name]`
//!   `["ok", rooms]`, the number of rooms the service was taken out of (task T620i);
//! - `[VERSION, "service-code", name]` is answered as `invite` is, with the service's address in place of the email;
//! - `[VERSION, "service-devices", name]` is answered `["devices", lines]`, one line per device, `number TAB live or
//!   revoked TAB name`, at most `DEVICE_LINES_BYTES` of them, then a last line that says how many were left out;
//! - `[VERSION, "service-revoke", name, number]` is answered `["ok", "revoked"]` or `["ok", "already revoked"]`;
//! - `[VERSION, "service-join", name, room, owner]` and `[VERSION, "service-leave", name, room, owner]` are answered
//!   `["ok"]` (task T620e);
//! - `[VERSION, "service-read", name, room, owner, "on" or "off"]` is answered `["ok", "changed"]` or `["ok", "already so"]`,
//!   as is `[VERSION, "service-post", name, room, owner, "on" or "off"]` (task T555), and `[VERSION, "service-rooms", name]` `["rooms", lines]`, one line per room as `service_admin::rooms_of` writes them,
//!   at most `DEVICE_LINES_BYTES` of them (task T622b);
//! - `[VERSION, "service-direct", name, "on" or "off"]` and `[VERSION, "service-look", name, "on" or "off"]` are answered as
//!   `person-moderator` is (tasks T552 and T554).
//! - `[VERSION, "service-notice-room", name, person, room name, "pin" or "leave"]` is answered `["ok", sentence]`, what the
//!   command prints (task T519).
//!
//! - `[VERSION, "person-devices", email]` is answered as `service-devices` is, and `[VERSION, "person-revoke", email,
//!   number]` as `service-revoke`; `[VERSION, "person-reset", email]` is answered `["ok", devices]`, the number of
//!   devices that stopped working (task T468). `[VERSION, "person-moderator", email, "on" or "off"]` is answered
//!   `["ok", "changed"]` or `["ok", "already so"]` (task T486), and so is `person-administrator` (task T572). `[VERSION, "person-archives", email, "all" or "no-direct",
//!   "do" or "try"]` is answered `["ok", added, already, left out]`, three numbers of rooms (task T496). `[VERSION, "person-add",
//!   email]` is answered as `person-moderator` is (task T497). `[VERSION, "person-left", email, successor or empty, "do" or
//!   "try"]` is answered `["left", devices, rooms, conversations, handed, kept]`: three numbers, `room TAB new owner` a line, and
//!   the rooms the person still owns, a line each, both at most half of `DEVICE_LINES_BYTES` (task T507).
//!   `[VERSION, "export", "begin", "person" or "room", address or short name, days]` and `[VERSION, "export", "made", "person" or
//!   "room", address or short name, SHA-256]` are answered `["ok"]` once the audit log has it (task T576).
//!
//! Any request the server cannot carry out is answered `["error", text]`, with the text the offline command prints.
//!
//! Secrets: an invitation's code is sent once, from the server to the command, over this owner-only socket. Nothing
//! here prints or logs it, or any request.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::audit_file::Audit;
use crate::directory_admin;
use crate::erase;
use crate::export;
use crate::group_admin;
use crate::health::{HealthProbe, Report};
use crate::joining_admin;
use crate::keeping_admin;
use crate::lab_admin::{self, AdminError, DisplayFailed, InviteReceipt, IssuedCode, ProtectedDisplay};
use crate::person_admin::{self, Farewell};
use crate::room_admin::{self, List};
use crate::rules_admin;
use crate::service_admin::{self, Record};
use crate::service_refusals::Shown;
use crewcraft_accounts::identity::normalize_email;
use crewcraft_server_core::account_store::AccountStore;
use crewcraft_server_core::archive_people::ArchivesOf;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::erase::{Bytes, Rewritten};
use crewcraft_server_core::export::Asked;

/// The control socket's name in the data directory.
pub const SOCKET_FILE: &str = "control.sock";
/// The first field of every request. A server refuses another version rather than guessing at it.
pub const VERSION: &str = "crewcraft-control 1";
/// The largest payload either side sends or accepts.
pub const MAX_FRAME: usize = 4096;
/// The most fields in one message.
pub const MAX_FIELDS: usize = 8;
/// One absolute budget for a whole exchange, on the server.
pub const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(10);
/// The command's budget: the server's, plus a moment to show the invitation and hear the server's last word.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_POLL: Duration = Duration::from_millis(20);
/// The most bytes of lines one `service-devices` or `service-rooms` answer carries, so it always fits a frame.
pub const DEVICE_LINES_BYTES: usize = 3000;

/// The server listening on its data directory's control socket. Dropping it removes the socket file, if it is still
/// the one this server made.
pub struct ControlSocket {
    listener: UnixListener,
    path: PathBuf,
    identity: (u64, u64),
}

impl ControlSocket {
    /// Listen on `<data>/control.sock`, owner-only. Call it while holding the data directory (the running server's
    /// `LabState`), so no other server can be using it. A socket left by a server that crashed is replaced once a
    /// connection to it is refused; a socket that answers, or anything at that path that is not a socket, is left
    /// alone and refused.
    pub fn bind(data: &Path) -> io::Result<Self> {
        let folder = fs::symlink_metadata(data)?;
        if !folder.is_dir() || folder.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the data directory must be a private directory"));
        }
        let path = data.join(SOCKET_FILE);
        match fs::symlink_metadata(&path) {
            Ok(existing) if existing.file_type().is_socket() => match UnixStream::connect(&path) {
                Ok(_) => return Err(io::Error::new(io::ErrorKind::AddrInUse, "another process answers on the control socket")),
                // Nothing listens: left behind by a server that did not stop cleanly.
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(&path)?,
                Err(error) => return Err(error),
            },
            Ok(_) => return Err(io::Error::new(io::ErrorKind::AlreadyExists, "something that is not a socket is where the control socket goes")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(&path)?;
        let created = fs::symlink_metadata(&path)?;
        // From here on, dropping `socket` removes the file again.
        let socket = Self { listener, path, identity: (created.dev(), created.ino()) };
        // The directory already keeps every other account out; the socket's own mode does too.
        fs::set_permissions(&socket.path, fs::Permissions::from_mode(0o600))?;
        if created.uid() != folder.uid() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the data directory belongs to another account"));
        }
        socket.listener.set_nonblocking(true)?;
        Ok(socket)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Answer requests one at a time until `stopped` says so, then remove the socket. Each request runs under the lock
    /// of the store it changes (the same locks as the device sessions), and nothing waits on the peer while holding one.
    pub fn serve(
        self,
        stopped: &dyn Fn() -> bool,
        accounts: &Mutex<AccountStore>,
        rooms: &Mutex<DurableServer>,
        now_ms: &dyn Fn() -> u64,
        mut health: HealthProbe,
        audit: &Audit,
    ) {
        let data = self.path.parent().unwrap_or(Path::new("."));
        while !stopped() {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let _ = answer(stream, data, (accounts, rooms), now_ms, &mut health, audit);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(IDLE_POLL),
                Err(error) if matches!(error.kind(), io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted) => {}
                // Out of descriptors or similar: keep serving chat, and try again shortly.
                Err(_) => thread::sleep(IDLE_POLL),
            }
        }
    }
}

impl Drop for ControlSocket {
    fn drop(&mut self) {
        let ours = fs::symlink_metadata(&self.path).is_ok_and(|now| (now.dev(), now.ino()) == self.identity);
        if ours {
            let _ = fs::remove_file(&self.path);
        }
    }
}

const STORE_UNAVAILABLE: &str = "the running server's state is unavailable; restart it";

fn answer(
    stream: UnixStream,
    data: &Path,
    (accounts, rooms): (&Mutex<AccountStore>, &Mutex<DurableServer>),
    now_ms: &dyn Fn() -> u64,
    health: &mut HealthProbe,
    audit: &Audit,
) -> io::Result<()> {
    // An accepted socket may inherit the listener's non-blocking mode.
    stream.set_nonblocking(false)?;
    let mut peer = Deadlined { stream, deadline: Instant::now() + EXCHANGE_TIMEOUT };
    let request = read_message(&mut peer)?;
    let fields: Vec<&str> = request.iter().map(String::as_str).collect();
    let record = Record { audit, now_ms: now_ms() };
    let outcome = match fields.as_slice() {
        [VERSION, "invite", email] => {
            let now = now_ms();
            let issue = |accounts: &mut AccountStore, display: &mut dyn ProtectedDisplay| {
                lab_admin::invite(accounts, email, None, now, display).map_err(debug_text)
            };
            // The address the store has: `invite` canonicalises it too.
            return invite(&mut peer, accounts, issue, || person_admin::code_shown(record, &canonical(email)?));
        }
        [VERSION, "joining-make", days, domains] => {
            let domains: Vec<&str> = domains.split_whitespace().collect();
            let days = days.parse().unwrap_or(0);
            let issue = |accounts: &mut AccountStore, display: &mut dyn ProtectedDisplay| {
                joining_admin::make(accounts, &domains, days, record.now_ms, display)
            };
            return invite(&mut peer, accounts, issue, || joining_admin::shown(record, &domains, days));
        }
        [VERSION, "joining-show"] => {
            accounts_change(accounts, |accounts| Ok(joining_admin::show(accounts, record.now_ms))).map(|says| vec!["ok".to_owned(), says])
        }
        [VERSION, "joining-end"] => accounts_change(accounts, |accounts| joining_admin::end(accounts, record)).map(changed_reply),
        [VERSION, "service-code", name] => {
            let issue = |accounts: &mut AccountStore, display: &mut dyn ProtectedDisplay| {
                lab_admin::invite_service(accounts, name, None, record.now_ms, display).map_err(|error| service_admin::explain_invite(name, &error))
            };
            return invite(&mut peer, accounts, issue, || service_admin::code_shown(record, name));
        }
        [VERSION, "service-create", name] => accounts_change(accounts, |accounts| service_admin::create(accounts, record, name)).map(|()| ok()),
        [VERSION, "service-remove", name] => both(accounts, rooms, |accounts, rooms| service_admin::remove(accounts, rooms, record, name))
            .map(|rooms| vec!["ok".to_owned(), rooms.to_string()]),
        [VERSION, "service-devices", name] => accounts_change(accounts, |accounts| service_admin::devices(accounts, name))
            .map(|devices| vec!["devices".to_owned(), service_admin::device_lines(&devices, DEVICE_LINES_BYTES)]),
        [VERSION, "service-revoke", name, number] => match number.parse::<u64>() {
            Ok(device) => accounts_change(accounts, |accounts| service_admin::revoke(accounts, record, name, device))
                .map(|revoked| vec!["ok".to_owned(), if revoked { "revoked" } else { "already revoked" }.to_owned()]),
            Err(_) => Err("a device number is a whole number".to_owned()),
        },
        [VERSION, "service-join", name, room, owner] => {
            both(accounts, rooms, |accounts, rooms| service_admin::join(accounts, rooms, record, name, room, &canonical(owner)?)).map(|()| ok())
        }
        [VERSION, "service-leave", name, room, owner] => {
            both(accounts, rooms, |accounts, rooms| service_admin::leave(accounts, rooms, record, name, room, &canonical(owner)?)).map(|()| ok())
        }
        [VERSION, "service-read", name, room, owner, on @ ("on" | "off")] => {
            let change = |accounts: &mut AccountStore, rooms: &mut DurableServer| {
                service_admin::reading(accounts, rooms, record, name, room, &canonical(owner)?, *on == "on")
            };
            both(accounts, rooms, change).map(|changed| vec!["ok".to_owned(), if changed { "changed" } else { "already so" }.to_owned()])
        }
        [VERSION, "service-post", name, room, owner, on @ ("on" | "off")] => {
            let change = |accounts: &mut AccountStore, rooms: &mut DurableServer| {
                service_admin::posting(accounts, rooms, record, name, room, &canonical(owner)?, *on == "on")
            };
            both(accounts, rooms, change).map(|changed| vec!["ok".to_owned(), if changed { "changed" } else { "already so" }.to_owned()])
        }
        [VERSION, "service-direct", name, on @ ("on" | "off")] => {
            accounts_change(accounts, |accounts| service_admin::direct(accounts, record, name, *on == "on")).map(changed_reply)
        }
        [VERSION, "service-look", name, on @ ("on" | "off")] => {
            accounts_change(accounts, |accounts| service_admin::look(accounts, record, name, *on == "on")).map(changed_reply)
        }
        [VERSION, "service-notice-room", name, person, room_name, pin @ ("pin" | "leave")] => {
            let change = |accounts: &mut AccountStore, rooms: &mut DurableServer| {
                service_admin::notice_room(accounts, rooms, record, name, &canonical(person)?, room_name, *pin == "pin")
            };
            both(accounts, rooms, change).map(|says| vec!["ok".to_owned(), says])
        }
        [VERSION, "service-rooms", name] => {
            both(accounts, rooms, |accounts, rooms| service_admin::rooms_of(accounts, rooms, name, DEVICE_LINES_BYTES))
                .map(|lines| vec!["rooms".to_owned(), lines])
        }
        [VERSION, "person-devices", email] => accounts_change(accounts, |accounts| person_admin::devices(accounts, &canonical(email)?))
            .map(|devices| vec!["devices".to_owned(), service_admin::device_lines(&devices, DEVICE_LINES_BYTES)]),
        [VERSION, "person-revoke", email, number] => match number.parse::<u64>() {
            Ok(device) => accounts_change(accounts, |accounts| person_admin::revoke(accounts, record, &canonical(email)?, device))
                .map(|revoked| vec!["ok".to_owned(), if revoked { "revoked" } else { "already revoked" }.to_owned()]),
            Err(_) => Err("a device number is a whole number".to_owned()),
        },
        [VERSION, "person-moderator", email, on @ ("on" | "off")] => {
            accounts_change(accounts, |accounts| person_admin::moderator(accounts, record, &canonical(email)?, *on == "on"))
                .map(|changed| vec!["ok".to_owned(), if changed { "changed" } else { "already so" }.to_owned()])
        }
        [VERSION, "person-administrator", email, on @ ("on" | "off")] => {
            accounts_change(accounts, |accounts| person_admin::administrator(accounts, record, &canonical(email)?, *on == "on")).map(changed_reply)
        }
        [VERSION, "person-add", email] => accounts_change(accounts, |accounts| person_admin::add(accounts, record, &canonical(email)?))
            .map(|changed| vec!["ok".to_owned(), if changed { "changed" } else { "already so" }.to_owned()]),
        [VERSION, "person-archives", email, which @ ("all" | "no-direct"), how @ ("do" | "try")] => {
            let change = |accounts: &mut AccountStore, rooms: &mut DurableServer| {
                person_admin::archives(accounts, rooms, record, &canonical(email)?, *which == "all", *how == "try")
            };
            both(accounts, rooms, change).map(|of| vec!["ok".to_owned(), of.added.to_string(), of.already.to_string(), of.left_out.to_string()])
        }
        [VERSION, "person-reset", email] => accounts_change(accounts, |accounts| person_admin::reset(accounts, record, &canonical(email)?))
            .map(|devices| vec!["ok".to_owned(), devices.to_string()]),
        [VERSION, "room", owner, name] => {
            rooms_change(rooms, |rooms| room_admin::create(rooms, record, &canonical(owner)?, name)).map(|slug| vec!["ok".to_owned(), slug])
        }
        [VERSION, "add-member", room, owner, member] => {
            rooms_change(rooms, |rooms| room_admin::add(rooms, record, room, &canonical(owner)?, &canonical(member)?)).map(|()| ok())
        }
        [VERSION, "remove-member", room, owner, member] => {
            let change = |accounts: &mut AccountStore, rooms: &mut DurableServer| {
                room_admin::remove(accounts, rooms, record, room, &canonical(owner)?, &canonical(member)?)
            };
            both(accounts, rooms, change).map(changed_reply)
        }
        [VERSION, "list", which, of, after] => match list_of(which, of, record.now_ms) {
            Some(list) => both(accounts, rooms, |accounts, rooms| room_admin::lines(accounts, rooms, list)).map(|lines| {
                let (shown, more) = room_admin::page(&lines, after, DEVICE_LINES_BYTES);
                vec!["list".to_owned(), shown.join("\n"), if more { "more" } else { "all" }.to_owned()]
            }),
            None => Err("the running server does not know that list".to_owned()),
        },
        [VERSION, "group", what @ ("add" | "remove"), name, person] => {
            let change = |accounts: &mut AccountStore, rooms: &mut DurableServer| {
                group_admin::change(accounts, rooms, record, name, &canonical(person)?, *what == "add")
            };
            both(accounts, rooms, change).map(|changed| vec!["ok".to_owned(), if changed { "changed" } else { "already so" }.to_owned()])
        }
        [VERSION, "retention", room, period] => {
            let room = Some(*room).filter(|room| !room.is_empty());
            rooms_change(rooms, |rooms| keeping_admin::keep(rooms, record, room, period)).map(changed_reply)
        }
        [VERSION, "rule", what, who] => rooms_change(rooms, |rooms| rules_admin::set(rooms, record, what, who)).map(changed_reply),
        [VERSION, "hold", case, kind, which] => {
            let change = |accounts: &mut AccountStore, rooms: &mut DurableServer| {
                let which = if *kind == "person" { canonical(which)? } else { (*which).to_owned() };
                keeping_admin::hold(accounts, rooms, record, case, (kind, &which))
            };
            both(accounts, rooms, change).map(changed_reply)
        }
        [VERSION, "hold-end", case] => rooms_change(rooms, |rooms| keeping_admin::end(rooms, record, case)).map(changed_reply),
        [VERSION, "person-detail", person, field, text] => {
            let change = |accounts: &mut AccountStore, rooms: &mut DurableServer| {
                directory_admin::change(accounts, rooms, record, &canonical(person)?, field, text)
            };
            both(accounts, rooms, change).map(changed_reply)
        }
        [VERSION, "person-picture", person, "off"] => {
            let change = |_: &mut AccountStore, rooms: &mut DurableServer| directory_admin::drop_picture(rooms, record, &canonical(person)?);
            both(accounts, rooms, change).map(changed_reply)
        }
        [VERSION, "person-left", email, successor, how @ ("do" | "try")] => {
            let change = |accounts: &mut AccountStore, rooms: &mut DurableServer| {
                let successor = Some(*successor).filter(|successor| !successor.is_empty()).map(canonical).transpose()?;
                person_admin::left(accounts, rooms, record, &canonical(email)?, successor.as_deref(), *how == "try")
            };
            both(accounts, rooms, change).map(|left| {
                let lines = |lines: &[String]| {
                    let lines: Vec<String> = lines.iter().map(|line| format!("{line}\n")).collect();
                    service_admin::fitting(&lines, DEVICE_LINES_BYTES / 2)
                };
                let numbers = [left.devices, left.rooms, left.conversations].map(|number| number.to_string());
                [vec!["left".to_owned()], numbers.to_vec(), vec![lines(&left.handed), lines(&left.kept)]].concat()
            })
        }
        [VERSION, "export", step @ ("begin" | "made"), kind, which, says] => match export::asked_of(kind, which) {
            Some(asked) if *step == "begin" => {
                both(accounts, rooms, |accounts, rooms| export::begin(accounts, rooms, record, asked, says)).map(|()| ok())
            }
            Some(asked) => export::made(record, asked, says).map(|()| ok()),
            None => Err("the running server does not export that".to_owned()),
        },
        [VERSION, "erase-files"] => {
            rooms_change(rooms, |rooms| erase::files(rooms, record)).map(|files| vec!["erased".to_owned(), files.to_string()])
        }
        [VERSION, "erase-journal", length, records, was, is, messages] => match rewritten(length, records, [was, is], messages) {
            Some(new) => rooms_change(rooms, |rooms| erase::go_on(rooms, record, data, &new)).map(|()| ok()),
            None => Err("the running server does not know that journal".to_owned()),
        },
        [VERSION, "health"] => {
            let report = health.run(accounts, rooms, now_ms());
            let mut reply = vec!["health".to_owned(), report.encode()];
            if let Some(refusals) = report.service_refusals() {
                reply.extend([refusals.json().to_string(), refusals.not_shown.to_string()]);
            }
            Ok(reply)
        }
        [version, ..] if *version != VERSION => Err("the running server speaks another control version; use the crewcraft-server it runs".to_owned()),
        _ => Err("the running server does not know that request".to_owned()),
    };
    match outcome {
        Ok(reply) => write_message(&mut peer, &reply.iter().map(String::as_str).collect::<Vec<_>>()),
        Err(text) => write_message(&mut peer, &["error", &text]),
    }
}

fn ok() -> Vec<String> {
    vec!["ok".to_owned()]
}

fn changed_reply(changed: bool) -> Vec<String> {
    vec!["ok".to_owned(), if changed { "changed" } else { "already so" }.to_owned()]
}

/// The list a `list` request names, and the other way round `list_words`.
fn list_of<'a>(which: &str, of: &'a str, now_ms: u64) -> Option<List<'a>> {
    match which {
        "people" => Some(List::People),
        "rooms" | "rooms-direct" => Some(List::Rooms { of: Some(of).filter(|of| !of.is_empty()), direct: which == "rooms-direct" }),
        "room-members" => Some(List::Members { room: of }),
        "groups" => Some(List::Groups),
        "directory" => Some(List::Directory),
        "group" => Some(List::Group { name: of }),
        "kept" => Some(List::Kept { now_ms }),
        "rules" => Some(List::Rules { person: Some(of).filter(|of| !of.is_empty()) }),
        "usage" => Some(List::Usage { days: of, now_ms }),
        "call-quality" => Some(List::CallQuality { days: of, now_ms }),
        _ => None,
    }
}

fn list_words(list: List<'_>) -> (&'static str, &str) {
    match list {
        List::People => ("people", ""),
        List::Rooms { of, direct } => (if direct { "rooms-direct" } else { "rooms" }, of.unwrap_or_default()),
        List::Members { room } => ("room-members", room),
        List::Groups => ("groups", ""),
        List::Directory => ("directory", ""),
        List::Group { name } => ("group", name),
        List::Usage { days, .. } => ("usage", days),
        List::CallQuality { days, .. } => ("call-quality", days),
        List::Kept { .. } => ("kept", ""),
        List::Rules { person } => ("rules", person.unwrap_or_default()),
    }
}

fn accounts_change<T>(accounts: &Mutex<AccountStore>, change: impl FnOnce(&mut AccountStore) -> Result<T, String>) -> Result<T, String> {
    let mut accounts = accounts.lock().map_err(|_| STORE_UNAVAILABLE.to_owned())?;
    change(&mut accounts)
}

/// A new journal, as `ControlClient::erase_journal` sends it. How long it is now is in the file.
fn rewritten(length: &str, records: &str, sums: [&str; 2], messages: &str) -> Option<Rewritten> {
    let sha256 = crate::audit_file::unhex;
    let was = Bytes { length: length.parse().ok()?, sha256: sha256(sums[0])? };
    Some(Rewritten { was, records: records.parse().ok()?, is: Bytes { length: 0, sha256: sha256(sums[1])? }, messages: messages.parse().ok()? })
}

fn rooms_change<T>(rooms: &Mutex<DurableServer>, change: impl FnOnce(&mut DurableServer) -> Result<T, String>) -> Result<T, String> {
    let mut rooms = rooms.lock().map_err(|_| STORE_UNAVAILABLE.to_owned())?;
    change(&mut rooms)
}

/// A change to the rooms that first asks, or changes, the accounts. Locked account first, then rooms, as the device
/// sessions do.
fn both<T>(
    accounts: &Mutex<AccountStore>,
    rooms: &Mutex<DurableServer>,
    change: impl FnOnce(&mut AccountStore, &mut DurableServer) -> Result<T, String>,
) -> Result<T, String> {
    let mut accounts = accounts.lock().map_err(|_| STORE_UNAVAILABLE.to_owned())?;
    let mut rooms = rooms.lock().map_err(|_| STORE_UNAVAILABLE.to_owned())?;
    change(&mut accounts, &mut rooms)
}

/// The command canonicalises addresses before it sends them; the server does again rather than trust that.
fn canonical(email: &str) -> Result<String, String> {
    normalize_email(email).map_err(debug_text)
}

/// The offline commands print a refusal's `Debug` form; the server sends the same text.
fn debug_text(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

/// Takes the issued code out of `lab_admin::invite`, so the store's lock is not held while the peer is waited on.
struct Captured(Option<(String, String)>);

impl ProtectedDisplay for Captured {
    fn show(&mut self, issued: &IssuedCode<'_>) -> Result<(), DisplayFailed> {
        self.0 = Some((issued.email().to_owned(), issued.code().to_owned()));
        Ok(())
    }
}

/// Issue an invitation with `issue` (for a person, or for a service's device) and hand its code to the command. Once
/// the command has shown it, `record` records that; what it could not record is the command's answer.
fn invite(
    peer: &mut Deadlined,
    accounts: &Mutex<AccountStore>,
    issue: impl FnOnce(&mut AccountStore, &mut dyn ProtectedDisplay) -> Result<InviteReceipt, String>,
    record: impl FnOnce() -> Result<(), String>,
) -> io::Result<()> {
    let mut captured = Captured(None);
    let issued = match accounts.lock() {
        Ok(mut accounts) => issue(&mut accounts, &mut captured),
        Err(_) => Err(STORE_UNAVAILABLE.to_owned()),
    };
    let receipt = match issued {
        Ok(receipt) => receipt,
        Err(text) => return write_message(peer, &["error", &text]),
    };
    let shown = match captured.0.take() {
        Some((email, code)) => {
            write_message(peer, &["code", &email, &code]).and_then(|()| read_message(peer)).is_ok_and(|answer| answer == ["shown"])
        }
        None => false,
    };
    if shown {
        return match record() {
            Ok(()) => write_message(peer, &["ok"]),
            Err(text) => write_message(peer, &["error", &text]),
        };
    }
    // Nobody saw the code: take the invitation back, as the offline command does when its display fails.
    let withdrawn = accounts.lock().is_ok_and(|mut accounts| lab_admin::withdraw(&mut accounts, &receipt.bootstrap_pub));
    write_message(peer, &["error", &debug_text(AdminError::DisplayFailed { withdrawn })])
}

/// A command's connection to the server running on a data directory.
pub struct ControlClient(Deadlined);

impl ControlClient {
    /// Connect to the server running on `data`, or `None` when none answers there (the command then opens the
    /// directory itself, as it does with no server running). Only a private directory, and a socket that belongs to
    /// the directory's owner, is trusted.
    pub fn connect(data: &Path) -> Option<Self> {
        let folder = fs::symlink_metadata(data).ok()?;
        if !folder.is_dir() || folder.permissions().mode() & 0o077 != 0 {
            return None;
        }
        let path = data.join(SOCKET_FILE);
        let socket = fs::symlink_metadata(&path).ok()?;
        if !socket.file_type().is_socket() || socket.uid() != folder.uid() {
            return None;
        }
        let stream = UnixStream::connect(&path).ok()?;
        Some(Self(Deadlined { stream, deadline: Instant::now() + COMMAND_TIMEOUT }))
    }

    /// Create a room owned by `owner` (a canonical address) and return its name, as `room` prints it.
    pub fn create_room(mut self, owner: &str, name: &str) -> io::Result<String> {
        write_message(&mut self.0, &[VERSION, "room", owner, name])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [ok, slug] if ok == "ok" => Ok(slug.clone()),
            other => Err(refused(other)),
        }
    }

    /// Add `member` to `room` on behalf of `owner` (canonical addresses).
    pub fn add_member(mut self, room: &str, owner: &str, member: &str) -> io::Result<()> {
        write_message(&mut self.0, &[VERSION, "add-member", room, owner, member])?;
        finished(read_message(&mut self.0)?)
    }

    /// Take `member` out of `room` on behalf of `owner` (task T507); `false` when they were not in it.
    pub fn remove_member(self, room: &str, owner: &str, member: &str) -> io::Result<bool> {
        self.changed(&[VERSION, "remove-member", room, owner, member])
    }

    /// The lines of `list` after the one that starts with `after`, and whether there are more (task T507).
    pub fn list(mut self, list: List<'_>, after: &str) -> io::Result<(String, bool)> {
        let (which, of) = list_words(list);
        write_message(&mut self.0, &[VERSION, "list", which, of, after])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [tag, lines, more] if tag == "list" => Ok((lines.clone(), more == "more")),
            other => Err(refused(other)),
        }
    }

    /// End the place of the person `email`, who left (task T507), or with `dry_run` only say what that means.
    pub fn person_left(mut self, email: &str, successor: Option<&str>, dry_run: bool) -> io::Result<Farewell> {
        write_message(&mut self.0, &[VERSION, "person-left", email, successor.unwrap_or_default(), if dry_run { "try" } else { "do" }])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [tag, devices, rooms, conversations, handed, kept] if tag == "left" => {
                let number = |text: &str| text.parse().map_err(|_| invalid("the running server sent an unexpected control reply"));
                let [handed, kept] = [handed, kept].map(|lines| lines.lines().map(str::to_owned).collect());
                Ok(Farewell { devices: number(devices)?, rooms: number(rooms)?, conversations: number(conversations)?, handed, kept })
            }
            other => Err(refused(other)),
        }
    }

    /// Ask the server to check what it depends on (task T241).
    pub fn health(mut self) -> io::Result<Report> {
        write_message(&mut self.0, &[VERSION, "health"])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            // A server older than task T620j reports no refusals.
            [tag, report] if tag == "health" => Report::decode(report),
            [tag, report, refusals, not_shown] if tag == "health" => {
                let mut report = Report::decode(report)?;
                let unreadable = || invalid("the running server sent unreadable service refusals");
                let counts = serde_json::from_str(refusals).ok().zip(not_shown.parse().ok());
                let shown = counts.and_then(|(counts, not_shown)| Shown::from_json(&counts, not_shown)).ok_or_else(unreadable)?;
                report.set_service_refusals(shown);
                Ok(report)
            }
            other => Err(refused(other)),
        }
    }

    /// Invite `email`. The server records the invitation, then sends its code to `show` (with the canonical address);
    /// `show` returns whether the code was shown. If it was not, the server withdraws the invitation and the error
    /// says so, as offline.
    pub fn invite(self, email: &str, show: impl FnOnce(&str, &str) -> bool) -> io::Result<()> {
        self.code_exchange(&[VERSION, "invite", email], show)
    }

    /// Make the joining link (task T637), as `invite` does an invitation; `show` gets whom it is for.
    pub fn joining_make(self, days: u64, domains: &[&str], show: impl FnOnce(&str, &str) -> bool) -> io::Result<()> {
        self.code_exchange(&[VERSION, "joining-make", &days.to_string(), &domains.join(" ")], show)
    }

    /// What `joining_admin::show` says.
    pub fn joining_show(mut self) -> io::Result<String> {
        write_message(&mut self.0, &[VERSION, "joining-show"])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [ok, says] if ok == "ok" => Ok(says.clone()),
            other => Err(refused(other)),
        }
    }

    /// End the joining link; `false` when there was none.
    pub fn joining_end(self) -> io::Result<bool> {
        self.changed(&[VERSION, "joining-end"])
    }

    /// Make the service account `name` (task T620c).
    pub fn service_create(mut self, name: &str) -> io::Result<()> {
        write_message(&mut self.0, &[VERSION, "service-create", name])?;
        finished(read_message(&mut self.0)?)
    }

    /// Invite a device of the service `name`, as `invite` does a person; `show` gets the service's address.
    pub fn service_code(self, name: &str, show: impl FnOnce(&str, &str) -> bool) -> io::Result<()> {
        self.code_exchange(&[VERSION, "service-code", name], show)
    }

    /// The devices of the service `name`, as the lines of `service_admin::device_lines`.
    pub fn service_devices(self, name: &str) -> io::Result<String> {
        self.devices_of("service-devices", name)
    }

    /// The devices of the person `email`, as the lines of `service_admin::device_lines` (task T468).
    pub fn person_devices(self, email: &str) -> io::Result<String> {
        self.devices_of("person-devices", email)
    }

    fn devices_of(mut self, request: &str, whose: &str) -> io::Result<String> {
        write_message(&mut self.0, &[VERSION, request, whose])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [tag, lines] if tag == "devices" => Ok(lines.clone()),
            other => Err(refused(other)),
        }
    }

    /// Revoke device `device` of the service `name`; `false` when it was revoked already.
    pub fn service_revoke(self, name: &str, device: u64) -> io::Result<bool> {
        self.revoke_of("service-revoke", name, device)
    }

    /// Revoke device `device` of the person `email`; `false` when it was revoked already (task T468).
    pub fn person_revoke(self, email: &str, device: u64) -> io::Result<bool> {
        self.revoke_of("person-revoke", email, device)
    }

    /// Make the person `email` an administrator, or no longer (task T572); `false` when they were that already.
    pub fn person_administrator(self, email: &str, on: bool) -> io::Result<bool> {
        self.changed(&[VERSION, "person-administrator", email, if on { "on" } else { "off" }])
    }

    /// Have the audit log say that `asked` is exported now, for the days `range` (task T576). Refused when there is no such thing.
    pub fn export_begins(self, asked: Asked<'_>, range: &str) -> io::Result<()> {
        self.export_step("begin", asked, range)
    }

    /// Have the audit log say that it was exported, with the SHA-256 of the export's `SHA256SUMS`.
    pub fn export_made(self, asked: Asked<'_>, sums: &str) -> io::Result<()> {
        self.export_step("made", asked, sums)
    }

    fn export_step(mut self, step: &str, asked: Asked<'_>, says: &str) -> io::Result<()> {
        let [kind, which] = export::words(asked);
        write_message(&mut self.0, &[VERSION, "export", step, kind, which, says])?;
        let reply = read_message(&mut self.0)?;
        if matches!(reply.as_slice(), [ok] if ok == "ok") { Ok(()) } else { Err(refused(&reply)) }
    }

    /// Make the person `email` a moderator, or no longer (task T486); `false` when they were that already.
    pub fn person_moderator(self, email: &str, on: bool) -> io::Result<bool> {
        self.changed(&[VERSION, "person-moderator", email, if on { "on" } else { "off" }])
    }

    /// Put `person` in the group `name`, or take them out; `false` when it was so already (task T520).
    pub fn group(self, name: &str, person: &str, on: bool) -> io::Result<bool> {
        self.changed(&[VERSION, "group", if on { "add" } else { "remove" }, name, person])
    }

    /// Begin to erase (`erase::files`): how many files of deleted messages went (task T578).
    pub fn erase_files(mut self) -> io::Result<usize> {
        write_message(&mut self.0, &[VERSION, "erase-files"])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [erased, files] if erased == "erased" => files.parse().map_err(|_| refused(&reply)),
            _ => Err(refused(&reply)),
        }
    }

    /// Let the server go on in the new journal (`erase::go_on`).
    pub fn erase_journal(mut self, new: &Rewritten) -> io::Result<()> {
        let [length, records, messages] = [new.was.length.to_string(), new.records.to_string(), new.messages.to_string()];
        let [was, is] = [new.was.sha256, new.is.sha256].map(|sum| crewcraft_server_core::file_store::hex(&sum));
        write_message(&mut self.0, &[VERSION, "erase-journal", &length, &records, &was, &is, &messages])?;
        let reply = read_message(&mut self.0)?;
        if matches!(reply.as_slice(), [ok] if ok == "ok") { Ok(()) } else { Err(refused(&reply)) }
    }

    /// Keep messages for `period` in `room`, or without one on the server (task T577); `false` when it was so already.
    pub fn retention(self, room: Option<&str>, period: &str) -> io::Result<bool> {
        self.changed(&[VERSION, "retention", room.unwrap_or_default(), period])
    }

    /// Let only `who` do `what` (`rules_admin::set`); `false` when it was so already.
    pub fn rule(self, what: &str, who: &str) -> io::Result<bool> {
        self.changed(&[VERSION, "rule", what, who])
    }

    /// Hold the person, the room or everything for a case (`keeping_admin::hold`); `false` when it was so already.
    pub fn hold(self, case: &str, (kind, which): (&str, &str)) -> io::Result<bool> {
        self.changed(&[VERSION, "hold", case, kind, which])
    }

    /// End a case; `false` when there is none of that name.
    pub fn hold_end(self, case: &str) -> io::Result<bool> {
        self.changed(&[VERSION, "hold-end", case])
    }

    /// Give `text` for the `field` of `person` in the directory; `false` when it was so already (task T560).
    pub fn person_detail(self, person: &str, field: &str, text: &str) -> io::Result<bool> {
        self.changed(&[VERSION, "person-detail", person, field, text])
    }

    /// Take the profile picture of `person` away; `false` when they have none (task T561).
    pub fn drop_picture(self, person: &str) -> io::Result<bool> {
        self.changed(&[VERSION, "person-picture", person, "off"])
    }

    /// Name the person `email` before their first sign-in (task T497); `false` when they were named already.
    pub fn person_add(self, email: &str) -> io::Result<bool> {
        self.changed(&[VERSION, "person-add", email])
    }

    fn changed(mut self, request: &[&str]) -> io::Result<bool> {
        write_message(&mut self.0, request)?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [ok, changed] if ok == "ok" => Ok(changed == "changed"),
            other => Err(refused(other)),
        }
    }

    /// Put the person `email` in every archive room (task T496), or with `dry_run` only count.
    pub fn person_archives(mut self, email: &str, one_to_one: bool, dry_run: bool) -> io::Result<ArchivesOf> {
        let (which, how) = (if one_to_one { "all" } else { "no-direct" }, if dry_run { "try" } else { "do" });
        write_message(&mut self.0, &[VERSION, "person-archives", email, which, how])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [ok, added, already, left_out] if ok == "ok" => {
                let number = |text: &str| text.parse().map_err(|_| invalid("the running server sent an unexpected control reply"));
                Ok(ArchivesOf { added: number(added)?, already: number(already)?, left_out: number(left_out)? })
            }
            other => Err(refused(other)),
        }
    }

    /// Let the person `email` start over (task T468). Returns how many of their devices stopped working.
    pub fn person_reset(mut self, email: &str) -> io::Result<usize> {
        write_message(&mut self.0, &[VERSION, "person-reset", email])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [ok, devices] if ok == "ok" => devices.parse().map_err(|_| invalid("the running server sent an unexpected control reply")),
            other => Err(refused(other)),
        }
    }

    fn revoke_of(mut self, request: &str, whose: &str, device: u64) -> io::Result<bool> {
        write_message(&mut self.0, &[VERSION, request, whose, &device.to_string()])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [ok, done] if ok == "ok" && done == "revoked" => Ok(true),
            [ok, done] if ok == "ok" && done == "already revoked" => Ok(false),
            other => Err(refused(other)),
        }
    }

    /// Remove the service `name` for good. Returns how many rooms it was taken out of (task T620i); `None` from a
    /// running server that is older than that and left it listed in its rooms.
    pub fn service_remove(mut self, name: &str) -> io::Result<Option<usize>> {
        write_message(&mut self.0, &[VERSION, "service-remove", name])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [ok] if ok == "ok" => Ok(None),
            [ok, rooms] if ok == "ok" => rooms.parse().map(Some).map_err(|_| invalid("the running server sent an unexpected control reply")),
            other => Err(refused(other)),
        }
    }

    /// Put the service `name` in `room`, in the name of its owner `owner` (task T620e).
    pub fn service_join(mut self, name: &str, room: &str, owner: &str) -> io::Result<()> {
        write_message(&mut self.0, &[VERSION, "service-join", name, room, owner])?;
        finished(read_message(&mut self.0)?)
    }

    /// Take the service `name` out of `room`, in the name of its owner `owner` (task T620e).
    pub fn service_leave(mut self, name: &str, room: &str, owner: &str) -> io::Result<()> {
        write_message(&mut self.0, &[VERSION, "service-leave", name, room, owner])?;
        finished(read_message(&mut self.0)?)
    }

    /// Let people write to the service `name` directly, or no longer (task T552); `false` when it was so already.
    pub fn service_direct(self, name: &str, on: bool) -> io::Result<bool> {
        self.changed(&[VERSION, "service-direct", name, if on { "on" } else { "off" }])
    }

    /// Let the service `name` read rooms it is not in, or no longer (task T554); `false` when it was so already.
    pub fn service_look(self, name: &str, on: bool) -> io::Result<bool> {
        self.changed(&[VERSION, "service-look", name, if on { "on" } else { "off" }])
    }

    /// Let the service `name` read `room`, or end that, in the name of its owner `owner`; `false` when it was so already
    /// (task T622b).
    pub fn service_read(mut self, name: &str, room: &str, owner: &str, on: bool) -> io::Result<bool> {
        write_message(&mut self.0, &[VERSION, "service-read", name, room, owner, if on { "on" } else { "off" }])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [ok, done] if ok == "ok" && done == "changed" => Ok(true),
            [ok, done] if ok == "ok" && done == "already so" => Ok(false),
            other => Err(refused(other)),
        }
    }

    /// Let the service `name` post in `room`, or only suggest messages there, as its `owner` (task T555). Returns whether
    /// anything changed.
    pub fn service_post(mut self, name: &str, room: &str, owner: &str, on: bool) -> io::Result<bool> {
        write_message(&mut self.0, &[VERSION, "service-post", name, room, owner, if on { "on" } else { "off" }])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [ok, done] if ok == "ok" && done == "changed" => Ok(true),
            [ok, done] if ok == "ok" && done == "already so" => Ok(false),
            other => Err(refused(other)),
        }
    }

    /// Make the room for the notices of the service `name` to `person` ahead of the first, and `pin` it (task T519). Returns
    /// what `service_admin::notice_room` says.
    pub fn service_notice_room(mut self, name: &str, person: &str, room_name: &str, pin: bool) -> io::Result<String> {
        write_message(&mut self.0, &[VERSION, "service-notice-room", name, person, room_name, if pin { "pin" } else { "leave" }])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [ok, says] if ok == "ok" => Ok(says.clone()),
            other => Err(refused(other)),
        }
    }

    /// The rooms the service `name` is in, as the lines of `service_admin::rooms_of` (task T622b).
    pub fn service_rooms(mut self, name: &str) -> io::Result<String> {
        write_message(&mut self.0, &[VERSION, "service-rooms", name])?;
        let reply = read_message(&mut self.0)?;
        match reply.as_slice() {
            [tag, lines] if tag == "rooms" => Ok(lines.clone()),
            other => Err(refused(other)),
        }
    }

    fn code_exchange(mut self, request: &[&str], show: impl FnOnce(&str, &str) -> bool) -> io::Result<()> {
        write_message(&mut self.0, request)?;
        let reply = read_message(&mut self.0)?;
        let shown = match reply.as_slice() {
            [tag, email, code] if tag == "code" => show(email, code),
            other => return Err(refused(other)),
        };
        drop(reply);
        let confirmed = write_message(&mut self.0, &[if shown { "shown" } else { "not shown" }]).and_then(|()| read_message(&mut self.0));
        match confirmed {
            Ok(last) => finished(last),
            Err(_) if shown => {
                Err(io::Error::other("the running server did not confirm the invitation, so it may have been withdrawn; invite again"))
            }
            Err(error) => Err(error),
        }
    }
}

fn finished(reply: Vec<String>) -> io::Result<()> {
    match reply.as_slice() {
        [ok] if ok == "ok" => Ok(()),
        other => Err(refused(other)),
    }
}

fn refused(reply: &[String]) -> io::Error {
    match reply {
        [tag, text] if tag == "error" => io::Error::other(text.clone()),
        _ => invalid("the running server sent an unexpected control reply"),
    }
}

/// A stream whose every read and write must finish before one absolute deadline.
struct Deadlined {
    stream: UnixStream,
    deadline: Instant,
}

impl Deadlined {
    fn remaining(&self) -> io::Result<Duration> {
        match self.deadline.checked_duration_since(Instant::now()) {
            Some(left) if !left.is_zero() => Ok(left),
            _ => Err(io::ErrorKind::TimedOut.into()),
        }
    }
}

/// The result of setting the next read's or write's timeout. macOS refuses `setsockopt` with `EINVAL` once a socket
/// is shut down both ways, which is exactly the state after the peer has sent its last reply and closed: that reply is
/// still buffered and must be read. A socket in that state cannot block (a read returns the buffered bytes, then end
/// of file; a write fails at once), so the read or write goes ahead without a new timeout. Linux accepts the call, so
/// there this never happens. The standard library's own refusal of a zero timeout carries no OS error and is kept.
fn timeout_set(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::InvalidInput && error.raw_os_error().is_some() => Ok(()),
        other => other,
    }
}

impl Read for Deadlined {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.remaining()?;
        timeout_set(self.stream.set_read_timeout(Some(left)))?;
        self.stream.read(buf)
    }
}

impl Write for Deadlined {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let left = self.remaining()?;
        timeout_set(self.stream.set_write_timeout(Some(left)))?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// A message's payload, without its length prefix. Refuses no fields, too many, a field over 65535 bytes, or a
/// payload over `MAX_FRAME`.
pub fn encode(fields: &[&str]) -> io::Result<Vec<u8>> {
    let count = u8::try_from(fields.len()).ok().filter(|count| *count != 0 && usize::from(*count) <= MAX_FIELDS);
    let count = count.ok_or_else(|| invalid("a control message has between 1 and 8 fields"))?;
    let mut payload = vec![count];
    for field in fields {
        let length = u16::try_from(field.len()).map_err(|_| invalid("a control message field is too long"))?;
        payload.extend_from_slice(&length.to_be_bytes());
        payload.extend_from_slice(field.as_bytes());
    }
    if payload.len() > MAX_FRAME {
        return Err(invalid("a control message is too long"));
    }
    Ok(payload)
}

/// The fields of a payload `encode` made. Anything else is refused: a wrong count, a field running past the end,
/// bytes left over, or text that is not UTF-8.
pub fn decode(payload: &[u8]) -> io::Result<Vec<String>> {
    let malformed = || invalid("a control message is malformed");
    if payload.len() > MAX_FRAME {
        return Err(invalid("a control message is too long"));
    }
    let (&count, mut rest) = payload.split_first().ok_or_else(malformed)?;
    if count == 0 || usize::from(count) > MAX_FIELDS {
        return Err(malformed());
    }
    let mut fields = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let (length, after) = rest.split_first_chunk::<2>().ok_or_else(malformed)?;
        let (field, after) = after.split_at_checked(usize::from(u16::from_be_bytes(*length))).ok_or_else(malformed)?;
        fields.push(String::from_utf8(field.to_vec()).map_err(|_| malformed())?);
        rest = after;
    }
    if !rest.is_empty() {
        return Err(malformed());
    }
    Ok(fields)
}

fn write_message(out: &mut impl Write, fields: &[&str]) -> io::Result<()> {
    let payload = encode(fields)?;
    let length = u32::try_from(payload.len()).map_err(|_| invalid("a control message is too long"))?;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(&payload);
    out.write_all(&frame)?;
    out.flush()
}

fn read_message(input: &mut impl Read) -> io::Result<Vec<String>> {
    let mut length = [0; 4];
    input.read_exact(&mut length)?;
    let length = usize::try_from(u32::from_be_bytes(length)).map_err(|_| invalid("a control message is too long"))?;
    if length == 0 || length > MAX_FRAME {
        return Err(invalid("a control message is empty or too long"));
    }
    let mut payload = vec![0; length];
    input.read_exact(&mut payload)?;
    decode(&payload)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    use super::{Deadlined, MAX_FRAME, encode, read_message, write_message};
    use crate::health::{MAX_AUDIT_DETAIL, REFUSALS_BYTES, Report};

    fn deadlined(stream: UnixStream) -> Deadlined {
        Deadlined { stream, deadline: Instant::now() + Duration::from_secs(5) }
    }

    /// The server sends its last reply and closes at once; the reply must still be read (macOS refused it: T238).
    #[test]
    fn a_reply_sent_before_the_peer_closed_is_read() {
        let (mut server, client) = UnixStream::pair().unwrap();
        write_message(&mut server, &["ok", "slug"]).unwrap();
        drop(server);
        let mut client = deadlined(client);
        assert_eq!(read_message(&mut client).unwrap(), ["ok", "slug"]);
        assert_eq!(read_message(&mut client).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    /// The health answer when it matters most: every check failing at length, with the longest details there can be
    /// (quotes, which JSON writes as two bytes each) and as many service refusals as are sent.
    #[test]
    fn a_health_answer_with_everything_failing_fits_one_message() {
        let mut report = Report::default();
        for name in ["accounts", "rooms", "disk", "identity_provider", "authorizer", "media_server"] {
            report.add(name, Err("\"".repeat(1000)));
        }
        report.add("audit", Err("\"".repeat(MAX_AUDIT_DETAIL)));
        let refusals = "x".repeat(REFUSALS_BYTES);
        let not_shown = u64::MAX.to_string();
        assert!(encode(&["health", &report.encode(), &refusals, &not_shown]).unwrap().len() <= MAX_FRAME);
    }

    /// Writing to a peer that has gone fails at once rather than waiting out the deadline.
    #[test]
    fn writing_to_a_closed_peer_fails() {
        let (server, client) = UnixStream::pair().unwrap();
        drop(server);
        let started = Instant::now();
        assert!(write_message(&mut deadlined(client), &["shown"]).is_err());
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
