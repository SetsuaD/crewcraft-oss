//! CrewCraft server binary.
//!
//! `first-run`, `serve`, `invite`, `room` and `add-member` run a network server from one data directory whose recorded
//! settings (`server.conf`) name the server and the address it listens on (task T231). The `lab` commands keep the
//! loopback-only lab, which pins its root from a separate file. While `serve` runs, `invite`, `room` and `add-member`
//! send their request to it over its control socket (Unix, task T238) instead of opening the directory. `health` only
//! asks a running server, over the same socket, and tries its listener (task T241). The `service` commands (task
//! T620c) manage service accounts the same two ways.

use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, IsTerminal, Read, Write};
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft_accounts::identity::normalize_email;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{
    FEATURE_ACTIVITY, FEATURE_ARCHIVE, FEATURE_CALLS, FEATURE_CONTINUE, FEATURE_FILE_LIST, FEATURE_FILES, FEATURE_GAP_REPLAY, FEATURE_GUEST_MEETINGS,
    FEATURE_LIST_ROOMS, FEATURE_MEETINGS, FEATURE_PINS_SAVED, FEATURE_REACTIONS, FEATURE_READ_STATE, FEATURE_ROOM_SETTINGS, FEATURE_SEARCH,
    FEATURE_THREADS,
};
use crewcraft_server::app_packages;
use crewcraft_server::app_releases::AppReleases;
use crewcraft_server::audit_file::{Audit, operator_name};
use crewcraft_server::backup::{self, Damage};
#[cfg(unix)]
use crewcraft_server::control::{self, ControlClient, ControlSocket};
use crewcraft_server::directory_admin;
use crewcraft_server::erase;
use crewcraft_server::export;
use crewcraft_server::group_admin;
use crewcraft_server::guest_lab;
#[cfg(unix)]
use crewcraft_server::health::{self, Report};
use crewcraft_server::identity_config;
use crewcraft_server::joining_admin;
use crewcraft_server::keeping_admin;
use crewcraft_server::lab_admin::{self, DisplayFailed, IssuedCode, ProtectedDisplay};
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::person_admin;
use crewcraft_server::room_admin::{self, List};
use crewcraft_server::rules_admin;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server::service_admin::{self, Record};
use crewcraft_server_core::export::Asked;
use crewcraft_server_core::room::Role;
use sha2::{Digest, Sha256};

const MAX_ROOT_DER: u64 = 16 * 1024;
const PUBLIC_ROOT: &str = server_install::PUBLIC_ROOT;

const USAGE: &str = "\
crewcraft-server first-run <new-data-directory> --name <server-name> --admin <email> [--listen <address:port>] [--public-port <port>]
    Create a server: its certificate authority, settings and public root (trust-root.der), and an invitation for
    the administrator, shown as a crewcraft://enroll link. The server name is the DNS name or IP address clients
    use. The listen address defaults to 127.0.0.1:7443; use 0.0.0.0:7443 or [::]:7443 for every interface.
    Behind port forwarding, --public-port is the port people connect to; invitations carry it.
    Run it in a private interactive terminal, or pass --invitation-file <new-file> for a scripted install: the
    invitation is then written to that new file, readable by its owner only. An existing directory is never changed.
crewcraft-server serve <data-directory>
    Serve with the recorded name and listen address until interrupted.
crewcraft-server health <data-directory>
    Check the running server: its stores, a write and read on its disk, its listener's certificate, the identity
    provider and external authorizer when identity.toml names them, and the media server when media.toml does. Prints one line of JSON within about 20 seconds,
    and exits non-zero when a check fails or no server is running. Run it as the server's own account; it is not available on Windows yet.
crewcraft-server backup <data-directory> <new-directory>
    Copy everything the server keeps into a new directory, and check that the copy opens and holds every uploaded
    file. The server can go on running. The new directory appears only when the copy is checked; an existing one is
    never changed. It holds the server's keys, so keep it as private as the data directory. Exits non-zero when
    there is no backup, and also when there is one but an uploaded file was already damaged or missing.
crewcraft-server restore <backup-directory> <new-data-directory>
    Copy a backup into a new data directory, with the same check, to serve from it. The backup stays as it is.
crewcraft-server restore <data-directory> <new-data-directory> --up-to-damage
    Without a backup to go back to: copy a data directory whose rooms.journal is damaged, without everything that was
    written to the rooms from the damaged place on. The damaged directory stays as it is.
crewcraft-server export <data-directory> <new-directory> --person <email> [--from <day>] [--to <day>]
crewcraft-server export <data-directory> <new-directory> --room <room> [--from <day>] [--to <day>]
    Write everything one person wrote, in every room and direct message, with the meetings and calls they had to do with,
    or everything in one room, into a new directory: pages to read (index.html), the same for programs (messages.jsonl,
    documents.jsonl, meetings.jsonl, calls.jsonl), the uploaded files, and what proves that it is complete and unchanged. Days are in UTC, such as 2026-01-31, the last one included. The
    server can go on running. The audit log says that it was made; index.html says what is not in it. Whoever has the
    directory can read all of it, so keep it private. Exits non-zero when an uploaded file is damaged or missing.
crewcraft-server invite <data-directory> <email> [--invitation-file <new-file>]
    Invite a person; shows the code and link in a private interactive terminal, or writes them to a new owner-only
    file.
crewcraft-server joining-link <data-directory> make <domain>... [--days <days>] [--invitation-file <new-file>]
    Make one link for everybody at your organization, in place of an invitation for each: whoever opens it and signs in
    at your identity provider with an address at one of the domains gets an account. Shown as invite shows one. It works
    for 30 days, or up to 365; a new one ends the one before. Only for a server with an identity provider (identity.toml).
crewcraft-server joining-link <data-directory> show
crewcraft-server joining-link <data-directory> end
    Say until when there is such a link and for whom, or end it. People who joined with it stay.
crewcraft-server person-add <data-directory> <email>
    Add a person before they sign in for the first time: others can write to them and put them in rooms, and they find
    all of it when they come. They still need an invitation (invite). person-reset takes this back.
crewcraft-server people <data-directory>
    List the people of this server, one a line: address, active, added (not signed in yet) or no device, how many
    devices work, and administrator, moderator, both or -.
crewcraft-server person-devices <data-directory> <email>
    List a person's devices: number, live or revoked, and name.
crewcraft-server person-revoke <data-directory> <email> <device-number>
    Stop one device of a person, for example a lost phone. Their other devices go on working.
crewcraft-server person-moderator <data-directory> <email> on|off
    Make a person a moderator of this server, or no longer. Moderators read the messages that people report, and can
    delete those, also in rooms they are not in; the audit log says what they did. For people whose access an external
    authorizer decides, it decides this too (its capability moderate), not this command.
crewcraft-server person-administrator <data-directory> <email> on|off
    Make a person an administrator of this server, or no longer. Administrators see its people in the app, add and
    invite them, remove a lost device and let somebody start over; the audit log says what they did. They cannot change
    themselves, moderators or other administrators there. It works from their next sign-in. For people whose access an
    external authorizer decides, it decides this too (its capability administer), not this command.
crewcraft-server person-archives <data-directory> <email> [--direct] [--dry-run]
    Put a person in every archive room, for example a new colleague after the import: they can read and search all of
    it from then on. Archived one-to-one conversations of others are left out, and only counted, without --direct.
    With --dry-run nothing changes. This cannot be taken back with a command.
crewcraft-server person-reset <data-directory> <email>
    Let a person start over, for example after they lost their authenticator, forgot their password or left: every
    device of theirs stops working, their sign-ins end, their unused invitation is withdrawn, and their password and
    authenticator are forgotten. What they wrote and their rooms stay. They come back with a new invitation (invite)
    and then choose a new password and set up a new authenticator.
crewcraft-server person-left <data-directory> <email> [--to <colleague>] [--dry-run]
    End the place of a person who left: what person-reset does, and they leave every room. A room they own alone gets
    another owner: the colleague if they are in it, otherwise an admin, otherwise a member. Direct messages and archives
    stay as they are, and so does what they wrote. With --dry-run nothing changes.
crewcraft-server rooms <data-directory> [<email>] [--direct]
    List the rooms of this server, or of one person: short name, room or archive, how many people, an owner, and the
    name. With --direct also direct messages and archived one-to-one conversations; never anybody's own notes.
crewcraft-server room-members <data-directory> <room>
    List who is in a room: address, and owner, admin, member or guest.
crewcraft-server group-add <data-directory> <group> <person>
crewcraft-server group-remove <data-directory> <group> <person>
    Put a person in a named group, or take them out. @group in a message tells those of its people who are in the room.
    A group is there from its first person to its last, and gives nobody access to anything.
crewcraft-server groups <data-directory> [<group>]
    List the groups and how many people each has, or the people in one.
crewcraft-server rule <data-directory> <what> everybody|nobody|only <group>,<group>|except <group>,<group>
    Say whom the organization lets do something: edit-messages and delete-messages (their own), create-rooms (and teams and
    channels), urgent-messages, send-files, start-calls (and schedule meetings) or invite-guests. It counts at once, for
    administrators too, and takes nothing back that was made before. At first everybody may do all of it.
crewcraft-server rules <data-directory> [<email>]
    Show these rules, or what one person may do and the rule that says so.
crewcraft-server retention <data-directory> [<days>|forever [--room <room>]]
crewcraft-server retention <data-directory> server --room <room>
    How long messages are kept: forever, unless you say after how many days they go, for the whole server or for one
    room. A room's own period goes before the server's; \"server\" takes it away again. Older messages and their files
    then go for good, from a day after the change on. Without a period it shows the periods, what is held, and how many
    messages would go now.
crewcraft-server hold <data-directory> <case> --person <email>|--room <room>|--everything
crewcraft-server hold-end <data-directory> <case>
    Keep what a legal case needs, however old it is: what a person wrote and their direct messages, a room, or everything.
    Run it once for each thing the case needs; hold-end lets go of all of them.
crewcraft-server erase-removed <data-directory>
    Take what deleted and removed messages said, and their files, off this server's disk, while it runs or not. Nobody is
    shown them before that either. What a legal case holds stays. Old backups still have the words: remove those yourself.
crewcraft-server person-detail <data-directory> <email> name|title|department|manager <text>
    What the directory says of a person: their name, job title, department, or the email address of their manager. They
    cannot change what you give. With an empty text in quotes you give nothing, and what they gave themself shows again.
crewcraft-server person-picture <data-directory> <email> off
    Take away the profile picture of a person that should not be there. They can give another.
crewcraft-server directory <data-directory>
    List everybody with their details: address, name, title, department, manager, phone and location, with tabs between
    them. Phone and location are only the person's own to give.
crewcraft-server usage <data-directory> [<days>]
    How much the server is used, for each of the last 30 days or as many as you say, and for all of them together:
    people who wrote or called, messages, messages of services, files, calls, calls nobody else joined, and minutes of
    calls. Only counts, with tabs between them; the days are in UTC. Imported history and own notes are not counted.
crewcraft-server look <data-directory>
    How the organization wants the app to look: its name, logo and themes, which appearance.toml, logo.png and the folder
    themes in the data directory give to the apps of everybody who signs in, or what is wrong with those files. It changes nothing.
crewcraft-server app-release <data-directory> <folder>
    Hand out a new version of the desktop apps: check the signed release in the folder (its .release.toml, that file's
    .sig, and the packages) and keep a copy of it. The apps of people who sign in learn of it at once, without a restart,
    unless apps.toml names another version for their system. Run it as the server's own account.
crewcraft-server call-quality <data-directory> [<days>]
    How the sound of calls was, for each of the last 30 days or as many as you say, and for all of them together: how
    many times somebody was in a call, how often it had no sound because the media server did not answer, or because
    nothing came through to the app, how often the connection was lost or poor, how many had no microphone or no speaker,
    and the average seconds until there was sound. The apps say so when they leave a call. Only counts.
crewcraft-server room <data-directory> <owner> <name>
crewcraft-server add-member <data-directory> <room> <owner> <member>
crewcraft-server remove-member <data-directory> <room> <owner> <member>
    Make a room, put a person in it, or take them out, the last two in the name of one of the room's owners. The room
    says who came or went.
crewcraft-server service <data-directory> <service-name> [--invitation-file <new-file>]
    Make a service account, the identity of another program, and show an invitation for its first device, as invite
    does. A name is 1 to 32 characters of a-z, 0-9 and '-', starting with a letter, and is never used twice.
crewcraft-server service-code <data-directory> <service-name> [--invitation-file <new-file>]
    Show an invitation for one more device of a service. A service has one unused invitation at a time: a new one
    replaces it.
crewcraft-server service-devices <data-directory> <service-name>
    List a service's devices: number, live or revoked, and name.
crewcraft-server service-revoke <data-directory> <service-name> <device-number>
    Revoke one device of a service.
crewcraft-server service-remove <data-directory> <service-name>
    Remove a service for good: its devices stop working, its unused invitation is withdrawn, its name stays taken.
crewcraft-server service-join <data-directory> <service-name> <room> <owner>
crewcraft-server service-leave <data-directory> <service-name> <room> <owner>
    Put a service in a room as a member, or take it out, in the name of one of the room's owners, as add-member
    does. Only these commands put a service in a room. A direct message is refused.
crewcraft-server service-read <data-directory> <service-name> <room> <owner> on|off
    Let a service that is in a room read what is written there from now on, or end that, in the name of one of the
    room's owners. The room gets a line that says so. Without it a service can only post.
crewcraft-server service-post <data-directory> <service-name> <room> <owner> on|off
    Off: the service may no longer post in the room, only suggest messages that somebody there sends. Said before
    service-join it never posts there. The room gets a line that says so.
crewcraft-server service-direct <data-directory> <service-name> on|off
    Let people write to a service directly, as to a person, or no longer. They find it when they start a direct
    message, and it reads what they write there.
crewcraft-server service-look <data-directory> <service-name> on|off
    Let a service read every room of the server without being in it, or no longer. It never sees a direct message or
    somebody's own notes. The app tells people that a service can do this, and the audit log has each page it reads.
crewcraft-server service-rooms <data-directory> <service-name>
    List the rooms a service is in: short name, what it may do, one of the owners, and the room's name.
crewcraft-server service-notice-room <data-directory> <service-name> <person> <room-name> [--pin]
    Make the room in which a service posts its notices for a person (service notify) before the first one. With --pin it
    goes to the top of their list, unless they changed a setting of that room themselves. Safe to run again.
crewcraft-server import <data-directory> --bundle <bundle-directory> [--map-domain <old>=<new>]... [--dry-run]
    Import history from another system as read-only archive rooms (docs/IMPORT.md), with the server stopped. Safe to
    run again: a second run adds nothing, a later export adds what is new. Writes import-report.json into the bundle
    directory and exits non-zero when any part of the bundle was refused. --dry-run changes nothing.
crewcraft-server export-teams --tenant <tenant> --client-id <application-id> --out <export-directory> [--chats-only]
        [--max-file-mb <n>] [--login-url <https-url>] [--graph-url <https-url>] [--ca-file <pem>]
    Export your own Microsoft Teams chats and channels through Microsoft Graph into the layout import-teams reads
    (docs/IMPORT.md). Sign in with the code it shows; the token stays in memory. Read-only permissions only.
    Running it again into the same directory resumes: what is already written is kept. Exits non-zero when a
    conversation or an attachment could not be exported.
crewcraft-server import-teams --export <teams-export-directory> --out <new-bundle-directory>
    Turn saved Microsoft Graph chat and channel pages into an import bundle (docs/IMPORT.md). Exits non-zero, after
    writing the bundle, when messages were left out because users.json does not name their sender.
crewcraft-server rebind <data-directory> <email> --issuer <issuer> --subject <subject>
    Bind an enrolled person to another identity at the organization's provider (for example after their account there
    was recreated), with the server stopped. Every re-bind is written to the audit log first-hand.
crewcraft-server audit <data-directory>
    Show the audit log of administrative actions and check its hash chain; exits non-zero if it does not check out.
crewcraft-server media-link-cert <data-directory> <media-server-name> <media-output-directory>
    Issue the certificates for the control connection to the media server (docs/CALLS.md): a new link CA of their
    own, the media server's certificate for <media-server-name> and this server's client certificate, good for 30
    days. Writes media-ca.pem, media-client.pem and media-client-key.pem into the data directory, and media.pem,
    media-key.pem and chat-ca.pem into the output directory for the media server, keys owner-only. Run it again to
    rotate: it replaces the files; copy the three new ones to the media server and restart both servers.
crewcraft-server lab init <new-state-directory>
crewcraft-server lab invite <state-directory> <trusted-root.der> <email>
crewcraft-server lab serve <state-directory> <trusted-root.der> <port>
crewcraft-server lab room <state-directory> <trusted-root.der> <owner> <name>
crewcraft-server lab add-member <state-directory> <trusted-root.der> <room> <owner> <member>
";

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("crewcraft-server: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[OsString]) -> io::Result<()> {
    match args {
        [] => version(),
        [flag] if flag == "--version" => version(),
        [flag] if flag == "--help" || flag == "help" => print!("{USAGE}"),
        [command, data, rest @ ..] if command == "first-run" => first_run(Path::new(data), rest)?,
        [command, data] if command == "serve" => serve(Path::new(data))?,
        [command, data, new] if command == "backup" => copy_data("Backup", Path::new(data), Path::new(new), Damage::Refuse)?,
        [command, backup, new] if command == "restore" => copy_data("Restored", Path::new(backup), Path::new(new), Damage::Refuse)?,
        [command, data, new, flag] if command == "restore" && flag == "--up-to-damage" => {
            copy_data("Restored", Path::new(data), Path::new(new), Damage::LeaveOut)?;
        }
        [command, data, new, kind, which, days @ ..] if command == "export" && (kind == "--person" || kind == "--room") => {
            let days = export_days(days)?;
            if kind == "--person" {
                export_data(Path::new(data), Path::new(new), Asked::Person(&lab_email(which)?), days)?;
            } else {
                export_data(Path::new(data), Path::new(new), Asked::Room(text_arg(which)?), days)?;
            }
        }
        [command, data] if command == "retention" => show_list(Path::new(data), List::Kept { now_ms: now_ms() }, "")?,
        [command, data, period] if command == "retention" => retention(Path::new(data), None, text_arg(period)?)?,
        [command, data, period, flag, room] if command == "retention" && flag == "--room" => {
            retention(Path::new(data), Some(text_arg(room)?), text_arg(period)?)?
        }
        [command, data, case, all] if command == "hold" && all == "--everything" => hold(Path::new(data), text_arg(case)?, ("everything", ""))?,
        [command, data, case, kind, which] if command == "hold" && kind == "--person" => {
            hold(Path::new(data), text_arg(case)?, ("person", &lab_email(which)?))?
        }
        [command, data, case, kind, which] if command == "hold" && kind == "--room" => {
            hold(Path::new(data), text_arg(case)?, ("room", text_arg(which)?))?
        }
        [command, data, case] if command == "hold-end" => hold_end(Path::new(data), text_arg(case)?)?,
        [command, data] if command == "erase-removed" => erase_removed(Path::new(data))?,
        [command, data] if command == "health" => check_health(Path::new(data))?,
        [command, data, email] if command == "invite" => invite(Path::new(data), text_arg(email)?, None)?,
        [command, data, email, flag, path] if command == "invite" && flag == "--invitation-file" => {
            invite(Path::new(data), text_arg(email)?, Some(Path::new(path)))?
        }
        [command, data, what, rest @ ..] if command == "joining-link" => joining_link(Path::new(data), text_arg(what)?, rest)?,
        [command, data, email] if command == "person-add" => person_add(Path::new(data), &lab_email(email)?)?,
        [command, data, email] if command == "person-devices" => person_devices(Path::new(data), &lab_email(email)?)?,
        [command, data, email, device] if command == "person-revoke" => person_revoke(Path::new(data), &lab_email(email)?, text_arg(device)?)?,
        [command, data, email, on] if command == "person-administrator" && (on == "on" || on == "off") => {
            person_administrator(Path::new(data), &lab_email(email)?, on == "on")?
        }
        [command, data, email, on] if command == "person-moderator" && (on == "on" || on == "off") => {
            person_moderator(Path::new(data), &lab_email(email)?, on == "on")?
        }
        [command, data, email, options @ ..] if command == "person-archives" => person_archives(Path::new(data), &lab_email(email)?, options)?,
        [command, data, email] if command == "person-reset" => person_reset(Path::new(data), &lab_email(email)?)?,
        [command, data, email, options @ ..] if command == "person-left" => person_left(Path::new(data), &lab_email(email)?, options)?,
        [command, data] if command == "people" => show_list(Path::new(data), List::People, "Nobody has an account.")?,
        [command, data, rest @ ..] if command == "rooms" => {
            let (direct, of): (Vec<&OsString>, Vec<&OsString>) = rest.iter().partition(|word| *word == "--direct");
            let of = match of.as_slice() {
                [] => None,
                [email] => Some(lab_email(email)?),
                _ => return Err(usage("rooms takes one address at most")),
            };
            show_list(Path::new(data), List::Rooms { of: of.as_deref(), direct: !direct.is_empty() }, "No rooms.")?
        }
        [command, data, name, person] if command == "group-add" || command == "group-remove" => {
            change_group(Path::new(data), text_arg(name)?, &lab_email(person)?, command == "group-add")?
        }
        [command, data, person, field, text] if command == "person-detail" => {
            person_detail(Path::new(data), &lab_email(person)?, text_arg(field)?, text_arg(text)?)?
        }
        [command, data, person, off] if command == "person-picture" && off == "off" => person_picture_off(Path::new(data), &lab_email(person)?)?,
        [command, data] if command == "directory" => show_list(Path::new(data), List::Directory, "Nobody has an account.")?,
        [command, data] if command == "groups" => show_list(Path::new(data), List::Groups, "No groups.")?,
        [command, data, what, who @ ..] if command == "rule" && !who.is_empty() => {
            let who = who.iter().map(text_arg).collect::<Result<Vec<_>, _>>()?.join(" ");
            set_rule(Path::new(data), text_arg(what)?, &who)?;
        }
        [command, data] if command == "rules" => show_list(Path::new(data), List::Rules { person: None }, "")?,
        [command, data, person] if command == "rules" => show_list(Path::new(data), List::Rules { person: Some(&lab_email(person)?) }, "")?,
        [command, data] if command == "usage" => show_list(Path::new(data), List::Usage { days: "30", now_ms: now_ms() }, "")?,
        [command, data, days] if command == "usage" => show_list(Path::new(data), List::Usage { days: text_arg(days)?, now_ms: now_ms() }, "")?,
        [command, data] if command == "look" => show_look(Path::new(data))?,
        [command, data, folder] if command == "app-release" => add_app_release(Path::new(data), Path::new(folder))?,
        [command, data] if command == "call-quality" => show_list(Path::new(data), List::CallQuality { days: "30", now_ms: now_ms() }, "")?,
        [command, data, days] if command == "call-quality" => {
            show_list(Path::new(data), List::CallQuality { days: text_arg(days)?, now_ms: now_ms() }, "")?;
        }
        [command, data, name] if command == "groups" => show_list(Path::new(data), List::Group { name: text_arg(name)? }, "Nobody is in it.")?,
        [command, data, room] if command == "room-members" => {
            show_list(Path::new(data), List::Members { room: text_arg(room)? }, "Nobody is in it.")?
        }
        [command, data, room, owner, member] if command == "remove-member" => {
            remove_member(Path::new(data), text_arg(room)?, &lab_email(owner)?, &lab_email(member)?)?
        }
        [command, data, name] if command == "service" => make_service(Path::new(data), text_arg(name)?, None)?,
        [command, data, name, flag, path] if command == "service" && flag == "--invitation-file" => {
            make_service(Path::new(data), text_arg(name)?, Some(Path::new(path)))?
        }
        [command, data, name] if command == "service-code" => invite_service(Path::new(data), text_arg(name)?, None)?,
        [command, data, name, flag, path] if command == "service-code" && flag == "--invitation-file" => {
            invite_service(Path::new(data), text_arg(name)?, Some(Path::new(path)))?
        }
        [command, data, name] if command == "service-devices" => service_devices(Path::new(data), text_arg(name)?)?,
        [command, data, name, device] if command == "service-revoke" => service_revoke(Path::new(data), text_arg(name)?, text_arg(device)?)?,
        [command, data, name] if command == "service-remove" => service_remove(Path::new(data), text_arg(name)?)?,
        [command, data, name, room, owner] if command == "service-join" => {
            service_room(Path::new(data), text_arg(name)?, text_arg(room)?, &lab_email(owner)?, true)?
        }
        [command, data, name, room, owner, on] if (command == "service-read" || command == "service-post") && (on == "on" || on == "off") => {
            let change = if command == "service-read" { service_read } else { service_post };
            change(Path::new(data), text_arg(name)?, text_arg(room)?, &lab_email(owner)?, on == "on")?
        }
        [command, data, name, on] if command == "service-direct" && (on == "on" || on == "off") => {
            service_direct(Path::new(data), text_arg(name)?, on == "on")?
        }
        [command, data, name, on] if command == "service-look" && (on == "on" || on == "off") => {
            service_look(Path::new(data), text_arg(name)?, on == "on")?
        }
        [command, data, name, person, room_name, pin @ ..] if command == "service-notice-room" && (pin.is_empty() || pin == ["--pin"]) => {
            service_notice_room(Path::new(data), text_arg(name)?, &lab_email(person)?, text_arg(room_name)?, !pin.is_empty())?
        }
        [command, data, name] if command == "service-rooms" => service_rooms(Path::new(data), text_arg(name)?)?,
        [command, data, name, room, owner] if command == "service-leave" => {
            service_room(Path::new(data), text_arg(name)?, text_arg(room)?, &lab_email(owner)?, false)?
        }
        [command, data, rest @ ..] if command == "import" => import(Path::new(data), rest)?,
        [command, data, email, f1, issuer, f2, subject] if command == "rebind" && f1 == "--issuer" && f2 == "--subject" => {
            rebind(Path::new(data), &lab_email(email)?, text_arg(issuer)?, text_arg(subject)?)?
        }
        [command, data] if command == "audit" => show_audit(Path::new(data))?,
        [command, data, name, out] if command == "media-link-cert" => {
            let until = crewcraft_server::media_link::issue_link(Path::new(data), Path::new(out), text_arg(name)?, now_ms())?;
            println!("Media link certificates issued, good until {until} (Unix seconds); rotate before then.");
            println!("Copy media.pem, media-key.pem and chat-ca.pem from {} to the media server.", Path::new(out).display());
        }
        [command, rest @ ..] if command == "export-teams" => export_teams(rest)?,
        [command, f1, export, f2, out] if command == "import-teams" && f1 == "--export" && f2 == "--out" => {
            import_teams(Path::new(export), Path::new(out))?
        }
        [command, data, owner, name] if command == "room" => println!("Room {}", create_room(Path::new(data), owner, name)?),
        [command, data, room, owner, member] if command == "add-member" => {
            add_member(Path::new(data), room, owner, member)?;
            println!("Member added.");
        }
        [lab, init, state] if lab == "lab" && init == "init" => init_lab(Path::new(state))?,
        [lab, invite, state, root, email] if lab == "lab" && invite == "invite" => {
            let email = email.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid email"))?;
            invite_to_lab(Path::new(state), Path::new(root), email)?;
        }
        [lab, serve, state, root, port] if lab == "lab" && serve == "serve" => {
            let port = port.to_str().and_then(|value| value.parse::<u16>().ok());
            let port = port.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid lab port"))?;
            serve_lab(Path::new(state), Path::new(root), port)?;
        }
        [lab, room, state, root, owner, name] if lab == "lab" && room == "room" => {
            let mut lab = lab_admin::reopen(Path::new(state), root_fingerprint(Path::new(root))?, now_ms()).map_err(lab_error)?;
            let owner = lab_email(owner)?;
            let name = text_arg(name)?;
            let slug = lab.rooms.create_room(&owner, name).map_err(lab_error)?;
            println!("Room {slug}");
        }
        [lab, add, state, root, room, owner, member] if lab == "lab" && add == "add-member" => {
            let mut lab = lab_admin::reopen(Path::new(state), root_fingerprint(Path::new(root))?, now_ms()).map_err(lab_error)?;
            let owner = lab_email(owner)?;
            let member = lab_email(member)?;
            lab.rooms.add_member(text_arg(room)?, &owner, &member, Role::Member).map_err(lab_error)?;
            println!("Member added.");
        }
        _ => {
            eprint!("{USAGE}");
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "unknown command"));
        }
    }
    Ok(())
}

fn version() {
    let (major, minor) = crewcraft_server_core::PROTOCOL_VERSION;
    println!("crewcraft-server {} (protocol {major}.{minor})", option_env!("CREWCRAFT_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")));
}

fn init_lab(state: &Path) -> io::Result<()> {
    let (_installation, root) = lab_admin::init(state, now_ms()).map_err(lab_error)?;
    let root_path = state.join(PUBLIC_ROOT);
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&root_path)?;
    file.write_all(&root.certificate_der)?;
    file.sync_all()?;
    #[cfg(unix)]
    File::open(state)?.sync_all()?;
    println!("Trusted root {}", root_path.display());
    println!("SHA-256 {}", RootFingerprint::from_der(&root.certificate_der));
    Ok(())
}

struct OperatorTerminal(std::io::Stdout);

impl ProtectedDisplay for OperatorTerminal {
    fn show(&mut self, issued: &IssuedCode<'_>) -> Result<(), DisplayFailed> {
        writeln!(self.0, "Private invitation for {}\n{}", issued.email(), issued.code()).map_err(|_| DisplayFailed)?;
        self.0.flush().map_err(|_| DisplayFailed)
    }
}

fn invite_to_lab(state: &Path, trusted_root: &Path, email: &str) -> io::Result<()> {
    let stdout = io::stdout();
    if !io::stdin().is_terminal() || !stdout.is_terminal() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "show invitations in a private interactive terminal"));
    }
    let mut installation = lab_admin::reopen(state, root_fingerprint(trusted_root)?, now_ms()).map_err(lab_error)?;
    let mut display = OperatorTerminal(stdout);
    lab_admin::invite(&mut installation.accounts, email, None, now_ms(), &mut display).map_err(lab_error)?;
    Ok(())
}

fn lab_error(error: impl std::fmt::Debug) -> io::Error {
    io::Error::other(format!("{error:?}"))
}

fn text_arg(value: &OsString) -> io::Result<&str> {
    value.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid text argument"))
}

fn lab_email(input: &OsString) -> io::Result<String> {
    normalize_email(text_arg(input)?).map_err(lab_error)
}

fn root_fingerprint(path: &Path) -> io::Result<[u8; 32]> {
    let mut root_der = Vec::new();
    File::open(path)?.take(MAX_ROOT_DER + 1).read_to_end(&mut root_der)?;
    if root_der.is_empty() || root_der.len() as u64 > MAX_ROOT_DER {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid trusted root certificate size"));
    }
    Ok(Sha256::digest(root_der).into())
}

struct FirstRun {
    name: ServerName,
    admin: String,
    listen: SocketAddr,
    public_port: Option<u16>,
    invitation_file: Option<PathBuf>,
}

fn parse_first_run(flags: &[OsString]) -> io::Result<FirstRun> {
    let (mut name, mut admin, mut listen, mut public_port, mut invitation_file) = (None, None, None, None, None);
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        let value = text_arg(flags.next().ok_or_else(|| usage("every first-run option takes a value"))?)?;
        let given_twice = match text_arg(flag)? {
            "--name" => name.replace(ServerName::parse(value).map_err(|error| usage_owned(error.to_string()))?).is_some(),
            "--admin" => admin.replace(normalize_email(value).map_err(|_| usage("--admin takes an email address"))?).is_some(),
            "--listen" => listen.replace(server_install::parse_listen(value).map_err(|error| usage_owned(error.to_string()))?).is_some(),
            "--public-port" => {
                let port =
                    value.parse::<u16>().ok().filter(|port| *port != 0).ok_or_else(|| usage("--public-port takes a port number (1 to 65535)"))?;
                public_port.replace(port).is_some()
            }
            "--invitation-file" => invitation_file.replace(PathBuf::from(value)).is_some(),
            _ => return Err(usage("first-run takes --name, --admin, --listen, --public-port and --invitation-file")),
        };
        if given_twice {
            return Err(usage("a first-run option was given twice"));
        }
    }
    let name = name.ok_or_else(|| usage("first-run needs --name <server-name>"))?;
    let admin = admin.ok_or_else(|| usage("first-run needs --admin <email>"))?;
    Ok(FirstRun { name, admin, listen: listen.unwrap_or_else(ServerConfig::default_listen), public_port, invitation_file })
}

fn first_run(data: &Path, flags: &[OsString]) -> io::Result<()> {
    let FirstRun { name, admin, listen, public_port, invitation_file } = parse_first_run(flags)?;
    // Creating the directory refuses an existing one atomically; this only refuses before asking for a terminal.
    if fs::symlink_metadata(data).is_ok() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "an installation already exists there; first-run never changes one"));
    }
    let out = match &invitation_file {
        Some(path) => {
            server_install::check_invitation_file(path)?;
            InvitationOut::File(path.clone())
        }
        None => {
            require_private_terminal(
                "run first-run in a private interactive terminal (it shows the administrator's invitation), or pass --invitation-file",
            )?;
            InvitationOut::Terminal(io::stdout())
        }
    };
    let config = ServerConfig { name, listen };
    let (mut installation, root) = server_install::create(data, &config, now_ms())?;
    if let Some(port) = public_port.filter(|port| *port != config.listen.port()) {
        server_install::write_public_port(data, port)?;
    }
    let server = server_install::link_server(&config, public_port);
    println!("Server {server}");
    println!("Listening on {}", config.listen);
    println!("Trusted root {}", data.join(PUBLIC_ROOT).display());
    println!("Root SHA-256 {}", RootFingerprint::from_der(&root.certificate_der));
    // A new server has no identity provider yet: the administrator chooses the way in.
    let mut display = LinkTerminal { out, server, root_sha256: root.sha256, signin: None };
    lab_admin::invite(&mut installation.accounts, &admin, None, now_ms(), &mut display).map_err(|error| {
        io::Error::other(format!("the server was created but the administrator was not invited ({error}); run invite to try again"))
    })?;
    if let Some(path) = invitation_file {
        println!("Invitation for {admin} written to {} (readable by its owner only)", path.display());
    }
    #[cfg(unix)]
    warn_if_control_socket_too_long(data);
    Ok(())
}

/// The longest path a Unix socket can be bound at: `sockaddr_un.sun_path` holds 108 bytes on Linux and 104 on macOS
/// and the BSDs, the closing NUL included.
#[cfg(unix)]
const SOCKET_PATH_LIMIT: usize = if cfg!(any(target_os = "linux", target_os = "android")) { 107 } else { 103 };

/// Say at first-run, not only when `serve` starts, that the data directory's path leaves no room for the control
/// socket (T238). The server works without it; `invite`, `room` and `add-member` then need the server stopped.
/// Measured on the absolute path, as a service manager usually passes one.
#[cfg(unix)]
fn warn_if_control_socket_too_long(data: &Path) {
    let socket = std::path::absolute(data).unwrap_or_else(|_| data.to_path_buf()).join(control::SOCKET_FILE);
    let length = socket.as_os_str().len();
    if length > SOCKET_PATH_LIMIT {
        eprintln!(
            "crewcraft-server: warning: the control socket {} would be {length} bytes, over this system's limit of \
             {SOCKET_PATH_LIMIT}; the server runs, but invite, room and add-member will need it stopped, and health cannot work. Use a shorter \
             data directory path (such as /var/lib/crewcraft) to avoid this.",
            socket.display()
        );
    }
}

/// `backup` and `restore` (task T489): a checked copy of a data directory, whose server may be running.
fn copy_data(what: &str, from: &Path, to: &Path, damage: Damage) -> io::Result<()> {
    let copied = backup::copy(from, to, damage, now_ms())?;
    let backup::Copied { rooms, files, bytes, unfinished, from_damage, damaged } = copied;
    println!("{what} to {}: {rooms} rooms, {files} uploaded files, {bytes} bytes. The copy opens.", to.display());
    for (name, bytes) in &unfinished {
        println!("  left out: the last {bytes} bytes of {name}, a record that was not written to its end");
    }
    if let Some((at, bytes)) = from_damage {
        println!("  left out: {bytes} bytes of rooms.journal, everything from byte {at} on, where it is damaged");
    }
    if damaged.is_empty() {
        return Ok(());
    }
    for name in &damaged {
        println!("  damaged or missing: {name}");
    }
    Err(io::Error::other(format!("{} uploaded files are damaged or missing in {} too; everything else was copied", damaged.len(), from.display())))
}

/// `health` (task T241): print what the running server and its listener report, and fail when any check does.
#[cfg(unix)]
fn check_health(data: &Path) -> io::Result<()> {
    let answered = match ControlClient::connect(data) {
        Some(running) => running.health(),
        None => Err(io::Error::other("no running server answers on its control socket")),
    };
    let mut report = match answered {
        Ok(report) => report,
        Err(error) => {
            let mut report = Report::default();
            report.add("server", Err(error.to_string()));
            report
        }
    };
    let config = server_install::read_config(data).map_err(|error| format!("cannot read the server's settings: {error}"));
    report.add("listener", config.and_then(|config| health::check_listener(data, &config)));
    println!("{report}");
    let failing = report.failing();
    if failing.is_empty() { Ok(()) } else { Err(io::Error::other(format!("unhealthy: {}", failing.join(", ")))) }
}

#[cfg(not(unix))]
fn check_health(_: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "health asks the running server over its control socket, which a Windows server does not have yet",
    ))
}

/// Where an invitation will be shown. Checked before anything is made or issued.
fn invitation_out(invitation_file: Option<&Path>) -> io::Result<InvitationOut> {
    match invitation_file {
        Some(path) => {
            server_install::check_invitation_file(path)?;
            Ok(InvitationOut::File(path.to_path_buf()))
        }
        None => {
            require_private_terminal("show invitations in a private interactive terminal, or pass --invitation-file")?;
            Ok(InvitationOut::Terminal(io::stdout()))
        }
    }
}

/// `service` (task T620c): make the service account `name`, then show an invitation for its first device.
fn make_service(data: &Path, name: &str, invitation_file: Option<&Path>) -> io::Result<()> {
    let out = invitation_out(invitation_file)?;
    create_service(data, name)?;
    println!("Service {name} made.");
    // The account exists from here on, and its name is taken for good: say so if the invitation fails.
    show_service_invitation(data, name, out, invitation_file)
        .map_err(|error| io::Error::new(error.kind(), format!("{error}; the service {name} exists, so get its invitation with service-code")))
}

/// An operation done now by a command with no running server, recorded in `audit` (task T620k). The command holds the
/// data directory, so nothing else writes the log meanwhile.
fn now_in(audit: &Audit) -> Record<'_> {
    Record { audit, now_ms: now_ms() }
}

/// `look`: only the files say it, so a running server is not asked.
fn show_look(data: &Path) -> io::Result<()> {
    if !data.join(server_install::CONFIG_FILE).is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} is not a server's data directory", data.display())));
    }
    for line in crewcraft_server::server_look::read(data)?.lines() {
        println!("{line}");
    }
    Ok(())
}

/// `app-release`: a running server finds it by itself, so it is not asked.
fn add_app_release(data: &Path, folder: &Path) -> io::Result<()> {
    if !data.join(server_install::CONFIG_FILE).is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} is not a server's data directory", data.display())));
    }
    let keys = crewcraft_update::ed25519::pinned_release_keys().map_err(io::Error::other)?;
    let added = app_packages::add(data, folder, &keys)?;
    println!("The server hands out CrewCraft {} for {}.", added.version, added.platforms.join(", "));
    if !added.missing.is_empty() {
        println!("Not in the folder, so not handed out: {}.", added.missing.join(", "));
    }
    Ok(())
}

fn create_service(data: &Path, name: &str) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(running) = ControlClient::connect(data) {
        return running.service_create(name);
    }
    let (mut installation, _) = open_offline(data)?;
    let audit = Audit::open(data);
    service_admin::create(&mut installation.accounts, now_in(&audit), name).map_err(io::Error::other)
}

/// `service-code`: an invitation for one more device of the service `name`.
fn invite_service(data: &Path, name: &str, invitation_file: Option<&Path>) -> io::Result<()> {
    let out = invitation_out(invitation_file)?;
    show_service_invitation(data, name, out, invitation_file)
}

/// What the running server answers, or, when none is running, what the block does with the installation itself. A server on
/// Windows has no socket to ask over.
macro_rules! ask_or_open {
    ($data:ident, $running:ident => $ask:expr, $offline:block) => {{
        #[cfg(unix)]
        {
            if let Some($running) = ControlClient::connect($data) { $ask } else $offline
        }
        #[cfg(not(unix))]
        $offline
    }};
}

/// `--from <day>` and `--to <day>`, each once at most.
fn export_days(options: &[OsString]) -> io::Result<export::Range> {
    let mut range = export::Range::default();
    for option in options.chunks(2) {
        let [name, day] = option else { return Err(usage("--from and --to are followed by a day such as 2026-01-31")) };
        let place = match name.to_str() {
            Some("--from") => &mut range.from,
            Some("--to") => &mut range.to,
            _ => return Err(usage("export takes --person or --room, then --from and --to")),
        };
        if place.replace(export::Range::day(text_arg(day)?).map_err(usage_owned)?).is_some() {
            return Err(usage("a day is given twice"));
        }
    }
    range.span().map_err(usage_owned)?;
    Ok(range)
}

/// `export` (task T576).
fn export_data(data: &Path, to: &Path, asked: Asked<'_>, days: export::Range) -> io::Result<()> {
    ask_or_open!(data, running => running.export_begins(asked, &days.words())?, {
        let (installation, _) = open_offline(data)?;
        export::begin(&installation.accounts, &installation.rooms, now_in(&Audit::open(data)), asked, &days.words()).map_err(io::Error::other)?
    });
    let export::Exported { rooms, messages, versions, meetings, calls, files, damaged, sums } = export::write(data, to, asked, days, now_ms())?;
    println!(
        "Exported to {}: {messages} messages, {versions} saved versions of documents, {meetings} meetings, {calls} calls and {files} files, from {rooms} rooms and direct messages.",
        to.display()
    );
    println!("SHA-256 of its SHA256SUMS: {sums}");
    ask_or_open!(data, running => running.export_made(asked, &sums)?, {
        // Holds the data directory, so that nothing else writes to the audit log.
        let _held = open_offline(data)?;
        export::made(now_in(&Audit::open(data)), asked, &sums).map_err(io::Error::other)?
    });
    for name in &damaged {
        println!("  damaged or missing on the server: {name}");
    }
    if damaged.is_empty() {
        return Ok(());
    }
    Err(io::Error::other(format!("{} uploaded files are damaged or missing on the server; everything else was exported", damaged.len())))
}

fn show_service_invitation(data: &Path, name: &str, out: InvitationOut, invitation_file: Option<&Path>) -> io::Result<()> {
    // A service never signs in, whichever way this server's people do, so its link does not say how.
    let mut display = LinkTerminal { signin: None, ..link_display(data, out)? };
    let issued = ask_or_open!(data, running => running.service_code(name, |address, code| display.show_text(address, code).is_ok()), {
        let (mut installation, _) = open_offline(data)?;
        lab_admin::invite_service(&mut installation.accounts, name, None, now_ms(), &mut display)
            .map_err(|error| service_admin::explain_invite(name, &error))
            .and_then(|_| service_admin::code_shown(now_in(&Audit::open(data)), name))
            .map_err(io::Error::other)
    });
    issued?;
    if let Some(path) = invitation_file {
        println!("Invitation for the service {name} written to {} (readable by its owner only)", path.display());
    }
    Ok(())
}

/// `service-devices`: the service's devices, one a line.
fn service_devices(data: &Path, name: &str) -> io::Result<()> {
    let lines = ask_or_open!(data, running => running.service_devices(name)?, {
        let (installation, _) = open_offline(data)?;
        let devices = service_admin::devices(&installation.accounts, name).map_err(io::Error::other)?;
        service_admin::device_lines(&devices, usize::MAX)
    });
    if lines.is_empty() {
        println!("The service {name} has no devices.");
    } else {
        print!("{lines}");
    }
    Ok(())
}

/// `service-revoke`: one device of the service stops working.
fn service_revoke(data: &Path, name: &str, device: &str) -> io::Result<()> {
    let device: u64 = device.parse().map_err(|_| usage("a device number is a whole number"))?;
    let revoked = ask_or_open!(data, running => running.service_revoke(name, device)?, {
        let (mut installation, _) = open_offline(data)?;
        service_admin::revoke(&mut installation.accounts, now_in(&Audit::open(data)), name, device).map_err(io::Error::other)?
    });
    if revoked {
        println!("Device {device} of the service {name} is revoked.");
    } else {
        println!("Device {device} of the service {name} was already revoked.");
    }
    Ok(())
}

/// `person-devices`: one line per device, the revoked ones too (task T468).
fn person_devices(data: &Path, email: &str) -> io::Result<()> {
    let lines = ask_or_open!(data, running => running.person_devices(email)?, {
        let (installation, _) = open_offline(data)?;
        let devices = person_admin::devices(&installation.accounts, email).map_err(io::Error::other)?;
        service_admin::device_lines(&devices, usize::MAX)
    });
    print!("{lines}");
    Ok(())
}

/// `person-revoke`: one device of the person stops working (task T468).
fn person_revoke(data: &Path, email: &str, device: &str) -> io::Result<()> {
    let device: u64 = device.parse().map_err(|_| usage("a device number is a whole number"))?;
    let revoked = ask_or_open!(data, running => running.person_revoke(email, device)?, {
        let (mut installation, _) = open_offline(data)?;
        person_admin::revoke(&mut installation.accounts, now_in(&Audit::open(data)), email, device).map_err(io::Error::other)?
    });
    println!("Device {device} of {email} {} revoked.", if revoked { "is" } else { "was already" });
    Ok(())
}

/// `person-add`: others can write to the person before they sign in for the first time (task T497).
fn person_add(data: &Path, email: &str) -> io::Result<()> {
    let added = ask_or_open!(data, running => running.person_add(email)?, {
        let (mut installation, _) = open_offline(data)?;
        person_admin::add(&mut installation.accounts, now_in(&Audit::open(data)), email).map_err(io::Error::other)?
    });
    println!("{email} {} added. Others can write to them now. To let them sign in, invite them.", if added { "is" } else { "was already" });
    Ok(())
}

/// `person-administrator`: whether the person looks after the people of the server in the app (task T572).
fn person_administrator(data: &Path, email: &str, on: bool) -> io::Result<()> {
    let changed = ask_or_open!(data, running => running.person_administrator(email, on)?, {
        let (mut installation, _) = open_offline(data)?;
        person_admin::administrator(&mut installation.accounts, now_in(&Audit::open(data)), email, on).map_err(io::Error::other)?
    });
    let was = if changed { "is now" } else { "already was" };
    println!("{email} {was} {} administrator.", if on { "an" } else { "no" });
    Ok(())
}

/// `person-moderator`: whether the person reads what people report (task T486).
fn person_moderator(data: &Path, email: &str, on: bool) -> io::Result<()> {
    let changed = ask_or_open!(data, running => running.person_moderator(email, on)?, {
        let (mut installation, _) = open_offline(data)?;
        person_admin::moderator(&mut installation.accounts, now_in(&Audit::open(data)), email, on).map_err(io::Error::other)?
    });
    let was = if changed { "is now" } else { "was already" };
    println!("{email} {was} {}moderator.", if on { "a " } else { "not a " });
    Ok(())
}

/// `person-archives`: the person can read and search what was imported (task T496).
fn person_archives(data: &Path, email: &str, options: &[OsString]) -> io::Result<()> {
    let (mut one_to_one, mut dry_run) = (false, false);
    for option in options {
        match text_arg(option)? {
            "--direct" => one_to_one = true,
            "--dry-run" => dry_run = true,
            other => return Err(usage_owned(format!("unknown person-archives option {other:?}"))),
        }
    }
    let of = ask_or_open!(data, running => running.person_archives(email, one_to_one, dry_run)?, {
        let (mut installation, _) = open_offline(data)?;
        let (accounts, rooms) = (&installation.accounts, &mut installation.rooms);
        person_admin::archives(accounts, rooms, now_in(&Audit::open(data)), email, one_to_one, dry_run).map_err(io::Error::other)?
    });
    let done = if dry_run { "Dry run: nothing was changed. Would put" } else { "Put" };
    println!("{done} {email} in {} archive rooms. They were in {} already.", of.added, of.already);
    if of.left_out > 0 {
        println!("Left out: {} archived one-to-one conversations of others (add --direct to include them).", of.left_out);
    }
    Ok(())
}

/// `person-left`: the person signs in no more and is in no room (task T507).
fn person_left(data: &Path, email: &str, options: &[OsString]) -> io::Result<()> {
    let (mut successor, mut dry_run) = (None, false);
    let mut options = options.iter();
    while let Some(option) = options.next() {
        match text_arg(option)? {
            "--to" => successor = Some(lab_email(options.next().ok_or_else(|| usage("--to takes an address"))?)?),
            "--dry-run" => dry_run = true,
            other => return Err(usage_owned(format!("unknown person-left option {other:?}"))),
        }
    }
    let successor = successor.as_deref();
    let left = ask_or_open!(data, running => running.person_left(email, successor, dry_run)?, {
        let (mut installation, _) = open_offline(data)?;
        let (accounts, rooms) = (&mut installation.accounts, &mut installation.rooms);
        person_admin::left(accounts, rooms, now_in(&Audit::open(data)), email, successor, dry_run).map_err(io::Error::other)?
    });
    if dry_run {
        println!("Dry run: nothing was changed. This is what would be so:");
    }
    println!("{email} no longer signs in. Devices that stopped working: {}. Rooms they are out of: {}.", left.devices, left.rooms);
    if left.conversations > 0 {
        println!("Direct messages and archives that stay as they are: {}.", left.conversations);
    }
    if !left.handed.is_empty() {
        println!("Rooms with a new owner:\n{}", left.handed.join("\n"));
    }
    if !left.kept.is_empty() {
        println!("Rooms that are still theirs, because nobody else there can become the owner:\n{}", left.kept.join("\n"));
    }
    Ok(())
}

/// `person-reset`: the person needs a new invitation, and with it sets up a new password and authenticator (task T468).
fn person_reset(data: &Path, email: &str) -> io::Result<()> {
    let devices = ask_or_open!(data, running => running.person_reset(email)?, {
        let (mut installation, _) = open_offline(data)?;
        person_admin::reset(&mut installation.accounts, now_in(&Audit::open(data)), email).map_err(io::Error::other)?
    });
    println!("{email} starts over. Devices that stopped working: {devices}. Invite them again to let them back in.");
    Ok(())
}

/// `service-join` and `service-leave`: the service is put in the room, or taken out of it.
fn service_room(data: &Path, name: &str, room: &str, owner: &str, join: bool) -> io::Result<()> {
    ask_or_open!(data, running => if join { running.service_join(name, room, owner)? } else { running.service_leave(name, room, owner)? }, {
        let (mut installation, _) = open_offline(data)?;
        let (accounts, rooms) = (&installation.accounts, &mut installation.rooms);
        let audit = Audit::open(data);
        let change = if join { service_admin::join } else { service_admin::leave };
        change(accounts, rooms, now_in(&audit), name, room, owner).map_err(io::Error::other)?;
    });
    if join {
        println!("Service {name} is in {room}.");
    } else {
        println!("Service {name} is out of {room}.");
    }
    Ok(())
}

/// `service-read` (task T622b): the service may read the room from now on, or no longer.
fn service_read(data: &Path, name: &str, room: &str, owner: &str, on: bool) -> io::Result<()> {
    let changed = ask_or_open!(data, running => running.service_read(name, room, owner, on)?, {
        let (mut installation, _) = open_offline(data)?;
        let (accounts, rooms) = (&installation.accounts, &mut installation.rooms);
        service_admin::reading(accounts, rooms, now_in(&Audit::open(data)), name, room, owner, on).map_err(io::Error::other)?
    });
    match (on, changed) {
        (true, true) => println!("Service {name} may read what is written in {room} from now on. The room was told."),
        (true, false) => println!("Service {name} may read {room} already."),
        (false, true) => println!("Service {name} may no longer read {room}. The room was told."),
        (false, false) => println!("Service {name} was not reading {room}."),
    }
    Ok(())
}

/// `service-post` (task T555): the service may post in the room, or only suggest messages there.
fn service_post(data: &Path, name: &str, room: &str, owner: &str, on: bool) -> io::Result<()> {
    let changed = ask_or_open!(data, running => running.service_post(name, room, owner, on)?, {
        let (mut installation, _) = open_offline(data)?;
        let (accounts, rooms) = (&installation.accounts, &mut installation.rooms);
        service_admin::posting(accounts, rooms, now_in(&Audit::open(data)), name, room, owner, on).map_err(io::Error::other)?
    });
    match (on, changed) {
        (true, true) => println!("Service {name} may post in {room} when it is in it. The room was told."),
        (true, false) => println!("Service {name} may post in {room} already, when it is in it."),
        (false, true) => println!("Service {name} may only suggest messages in {room}, not post. The room was told."),
        (false, false) => println!("Service {name} may only suggest messages in {room} already."),
    }
    Ok(())
}

/// `service-direct` (task T552): people may write to the service, or no longer.
fn service_direct(data: &Path, name: &str, on: bool) -> io::Result<()> {
    let changed = ask_or_open!(data, running => running.service_direct(name, on)?, {
        let (mut installation, _) = open_offline(data)?;
        service_admin::direct(&mut installation.accounts, now_in(&Audit::open(data)), name, on).map_err(io::Error::other)?
    });
    match (on, changed) {
        (true, true) => println!("People may write to the service {name} now. It reads what they write to it."),
        (true, false) => println!("People may write to the service {name} already."),
        (false, true) => println!("People find the service {name} no longer. Those who wrote to it still have their direct message with it."),
        (false, false) => println!("People may not write to the service {name}."),
    }
    Ok(())
}

/// `service-look` (task T554): the service may read rooms it is not in, or no longer.
fn service_look(data: &Path, name: &str, on: bool) -> io::Result<()> {
    let changed = ask_or_open!(data, running => running.service_look(name, on)?, {
        let (mut installation, _) = open_offline(data)?;
        service_admin::look(&mut installation.accounts, now_in(&Audit::open(data)), name, on).map_err(io::Error::other)?
    });
    match (on, changed) {
        (true, true) => println!("The service {name} may read every room now, without being in it. It does not see direct messages."),
        (true, false) => println!("The service {name} may read every room already."),
        (false, true) => println!("The service {name} may read only the rooms it is in and was let in to read."),
        (false, false) => println!("The service {name} may not read rooms it is not in."),
    }
    Ok(())
}

/// `service-notice-room` (task T519): the room for a person's notices is there, before the first one.
fn service_notice_room(data: &Path, name: &str, person: &str, room_name: &str, pin: bool) -> io::Result<()> {
    let says = ask_or_open!(data, running => running.service_notice_room(name, person, room_name, pin)?, {
        let (mut installation, _) = open_offline(data)?;
        let (accounts, rooms) = (&installation.accounts, &mut installation.rooms);
        service_admin::notice_room(accounts, rooms, now_in(&Audit::open(data)), name, person, room_name, pin).map_err(io::Error::other)?
    });
    println!("{says}");
    Ok(())
}

/// `service-rooms` (task T622b): the rooms the service is in, one a line.
fn service_rooms(data: &Path, name: &str) -> io::Result<()> {
    let lines = ask_or_open!(data, running => running.service_rooms(name)?, {
        let (installation, _) = open_offline(data)?;
        service_admin::rooms_of(&installation.accounts, &installation.rooms, name, usize::MAX).map_err(io::Error::other)?
    });
    if lines.is_empty() {
        println!("The service {name} is in no room.");
    } else {
        print!("{lines}");
    }
    Ok(())
}

/// `service-remove`: the service is gone for good, and out of its rooms.
fn service_remove(data: &Path, name: &str) -> io::Result<()> {
    let rooms = ask_or_open!(data, running => running.service_remove(name)?, {
        let (mut installation, _) = open_offline(data)?;
        let audit = Audit::open(data);
        let removed = service_admin::remove(&mut installation.accounts, &mut installation.rooms, now_in(&audit), name);
        Some(removed.map_err(io::Error::other)?)
    });
    println!("Service {name} removed. Its devices no longer work, and its name stays taken.");
    match rooms {
        Some(0) => println!("It was in no room."),
        Some(1) => println!("It was taken out of the 1 room it was in."),
        Some(rooms) => println!("It was taken out of the {rooms} rooms it was in."),
        None => {
            println!("The running server is older than this command and left the service listed in its rooms.");
            println!("Take it out of each with service-leave, or restart the server and run service-remove again.");
        }
    }
    Ok(())
}

fn invite(data: &Path, email: &str, invitation_file: Option<&Path>) -> io::Result<()> {
    let out = invitation_out(invitation_file)?;
    // A running server issues the invitation itself (T238); the code comes back over its owner-only socket.
    #[cfg(unix)]
    if let Some(running) = ControlClient::connect(data) {
        let mut display = link_display(data, out)?;
        running.invite(email, |email, code| display.show_text(email, code).is_ok())?;
        if let Some(path) = invitation_file {
            println!("Invitation for {email} written to {} (readable by its owner only)", path.display());
        }
        return Ok(());
    }
    let (mut installation, _) = open_offline(data)?;
    let mut display = link_display(data, out)?;
    lab_admin::invite(&mut installation.accounts, email, None, now_ms(), &mut display).map_err(lab_error)?;
    let address = normalize_email(email).map_err(lab_error)?;
    person_admin::code_shown(now_in(&Audit::open(data)), &address).map_err(io::Error::other)?;
    if let Some(path) = invitation_file {
        println!("Invitation for {email} written to {} (readable by its owner only)", path.display());
    }
    Ok(())
}

/// `joining-link` (task T637): make the one link an organization's people join with, say what there is, or end it.
fn joining_link(data: &Path, what: &str, rest: &[OsString]) -> io::Result<()> {
    match (what, rest) {
        ("show", []) => {
            let says = ask_or_open!(data, running => running.joining_show()?, {
                let (installation, _) = open_offline(data)?;
                joining_admin::show(&installation.accounts, now_ms())
            });
            println!("{says}");
            Ok(())
        }
        ("end", []) => {
            let ended = ask_or_open!(data, running => running.joining_end()?, {
                let (mut installation, _) = open_offline(data)?;
                joining_admin::end(&mut installation.accounts, now_in(&Audit::open(data))).map_err(io::Error::other)?
            });
            println!("{}", if ended { "The joining link no longer works." } else { "There was no joining link." });
            Ok(())
        }
        ("make", rest) => make_joining_link(data, rest),
        _ => Err(usage("joining-link is followed by make, show or end")),
    }
}

fn make_joining_link(data: &Path, rest: &[OsString]) -> io::Result<()> {
    let (mut domains, mut days, mut file) = (Vec::new(), joining_admin::DAYS, None);
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        match text_arg(word)? {
            "--days" => {
                let given = words.next().ok_or_else(|| usage("--days is followed by a number"))?;
                days = text_arg(given)?.parse().map_err(|_| usage("--days is followed by a number"))?;
            }
            "--invitation-file" => file = Some(Path::new(words.next().ok_or_else(|| usage("--invitation-file is followed by a new file"))?)),
            option if option.starts_with("--") => return Err(usage_owned(format!("unknown joining-link option {option:?}"))),
            domain => domains.push(domain),
        }
    }
    let mut display = link_display(data, invitation_out(file)?)?;
    if display.signin.is_none() {
        return Err(usage("a joining link needs an identity provider that says who somebody is (identity.toml); use invite"));
    }
    let made = ask_or_open!(data, running => running.joining_make(days, &domains, |who, code| display.show_text(who, code).is_ok()), {
        let (mut installation, _) = open_offline(data)?;
        joining_admin::make(&mut installation.accounts, &domains, days, now_ms(), &mut display)
            .and_then(|_| joining_admin::shown(now_in(&Audit::open(data)), &domains, days))
            .map_err(io::Error::other)
    });
    made?;
    if let Some(path) = file {
        println!("The joining link is written to {} (readable by its owner only)", path.display());
    }
    Ok(())
}

/// How a link for this installation is shown: its recorded name and public port, and its root.
fn link_display(data: &Path, out: InvitationOut) -> io::Result<LinkTerminal> {
    let config = server_install::read_config(data)?;
    let root_sha256 = server_install::root_sha256(data)?;
    let server = server_install::link_server(&config, server_install::read_public_port(data)?);
    Ok(LinkTerminal { out, server, root_sha256, signin: invitation_signin(data)? })
}

/// How this installation's invitations say people sign in (T611k): through the organization when `identity.toml`
/// configures a provider (a file that does not parse is an error, as it is for `serve`), else unsaid.
fn invitation_signin(data: &Path) -> io::Result<Option<crewcraft_enroll::SignInWay>> {
    let path = data.join(identity_config::IDENTITY_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => {
            identity_config::parse(&text).map_err(|error| usage_owned(format!("{}: {error}", path.display())))?;
            Ok(Some(crewcraft_enroll::SignInWay::Organization))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn create_room(data: &Path, owner: &OsString, name: &OsString) -> io::Result<String> {
    #[cfg(unix)]
    if let Some(running) = ControlClient::connect(data) {
        return running.create_room(&lab_email(owner)?, text_arg(name)?);
    }
    let (mut installation, _) = open_offline(data)?;
    room_admin::create(&mut installation.rooms, now_in(&Audit::open(data)), &lab_email(owner)?, text_arg(name)?).map_err(io::Error::other)
}

/// `rebind` (task T611l): bind `email`'s person to `(issuer, subject)`, offline, and record it in the audit log.
fn rebind(data: &Path, email: &str, issuer: &str, subject: &str) -> io::Result<()> {
    let (mut installation, _) = open_offline(data)?;
    if installation.accounts.person(email).is_none() {
        return Err(usage_owned(format!("no one has enrolled as {email}")));
    }
    let before = installation.accounts.external_of(email).map(|(i, s)| format!("{i} {s}")).unwrap_or_else(|| "none".to_owned());
    installation.accounts.bind_external(email, issuer, subject).map_err(|error| match error {
        crewcraft_server_core::account_store::StoreError::ExternalInUse => usage_owned("that identity is already bound to another person".to_owned()),
        other => lab_error(other),
    })?;
    let action = crewcraft_server_core::admin::action_text(&["identity.rebind", email, "to", issuer, subject, "was", &before]);
    crewcraft_server::audit_file::append(data, &operator_name(), &action, now_ms())
        .map_err(|error| io::Error::other(format!("{email} was re-bound, but the audit entry could not be written: {error}")))?;
    println!("{email} now signs in as {subject} at {issuer} (was {before}). Recorded in {}.", crewcraft_server::audit_file::AUDIT_FILE);
    Ok(())
}

/// `audit` (task T611l): print the audit log and check its chain.
fn show_audit(data: &Path) -> io::Result<()> {
    let entries = crewcraft_server::audit_file::read(data)?;
    for entry in &entries {
        println!("{} {} {}: {}", entry.seq, entry.at_ms, entry.actor, entry.action);
    }
    match entries.last() {
        Some(last) => println!("{} entries; the chain checks out; head {}", entries.len(), server_install::hex(&last.hash)),
        None => println!("The audit log is empty."),
    }
    Ok(())
}

/// `import-teams` (docs/IMPORT.md, task T350c): read a Teams export into a new bundle directory.
fn import_teams(export: &Path, out: &Path) -> io::Result<()> {
    let report = crewcraft_server::import_teams::read_teams(export, out)?;
    println!("Bundle written to {}", out.display());
    println!("  {} conversations, {} messages", report.conversations, report.messages);
    println!("  {} attachments captured, {} not captured", report.files_captured, report.files_not_captured);
    if report.system_messages > 0 {
        println!("  {} system messages left out", report.system_messages);
    }
    if report.unmapped_senders.is_empty() {
        return Ok(());
    }
    let left_out: usize = report.unmapped_senders.values().sum();
    for (sender, count) in &report.unmapped_senders {
        println!("  sender {sender:?} is not in users.json: {count} messages left out");
    }
    Err(io::Error::other(format!("{left_out} messages were left out: add their senders to users.json and run it again into a new directory")))
}

/// `export-teams` (docs/IMPORT.md "Exporting from Teams", task T351): sign in with a device code and export the
/// person's chats and channels through Microsoft Graph.
fn export_teams(rest: &[OsString]) -> io::Result<()> {
    use crewcraft_server::export_teams::{ExportOptions, Hooks, MAX_FILE_BYTES_LIMIT, sign_in};
    let (mut tenant, mut client_id, mut out, mut ca_file) = (None, None, None::<PathBuf>, None::<PathBuf>);
    let (mut login_url, mut graph_url, mut max_file_mb, mut chats_only) = (None, None, None, false);
    let mut args = rest.iter();
    while let Some(flag) = args.next() {
        let flag = text_arg(flag)?;
        if flag == "--chats-only" {
            chats_only = true;
            continue;
        }
        let value = args.next().ok_or_else(|| usage_owned(format!("{flag} takes a value")))?;
        let slot = match flag {
            "--tenant" => tenant.replace(text_arg(value)?.to_owned()).is_some(),
            "--client-id" => client_id.replace(text_arg(value)?.to_owned()).is_some(),
            "--login-url" => login_url.replace(text_arg(value)?.to_owned()).is_some(),
            "--graph-url" => graph_url.replace(text_arg(value)?.to_owned()).is_some(),
            "--out" => out.replace(PathBuf::from(value)).is_some(),
            "--ca-file" => ca_file.replace(PathBuf::from(value)).is_some(),
            "--max-file-mb" => {
                let mb = text_arg(value)?.parse::<u64>().ok().filter(|mb| (1..=MAX_FILE_BYTES_LIMIT >> 20).contains(mb));
                max_file_mb.replace(mb.ok_or_else(|| usage("--max-file-mb takes a number of MiB from 1 to 1024"))?).is_some()
            }
            other => return Err(usage_owned(format!("unknown export-teams option {other:?}"))),
        };
        if slot {
            return Err(usage_owned(format!("{flag} is given twice")));
        }
    }
    let tenant = tenant.ok_or_else(|| usage("export-teams needs --tenant <tenant id or domain>"))?;
    let client_id = client_id.ok_or_else(|| usage("export-teams needs --client-id <application id of your app registration>"))?;
    let out = out.ok_or_else(|| usage("export-teams needs --out <export directory>"))?;
    let mut options = ExportOptions::new(&tenant, &client_id);
    options.chats_only = chats_only;
    if let Some(url) = login_url {
        options.login_url = url;
    }
    if let Some(url) = graph_url {
        options.graph_url = url;
    }
    if let Some(mb) = max_file_mb {
        options.max_file_bytes = mb << 20;
    }
    if let Some(path) = ca_file {
        options.roots = crewcraft_https::Roots::Pem(fs::read(path)?);
    }
    let hooks = Hooks {
        show: Box::new(|code| {
            println!("To sign in, open {} in a browser and enter the code {}", code.verification_uri, code.user_code);
            println!("(the code expires in {} minutes)", code.expires_in.as_secs().div_ceil(60));
        }),
        pause: Box::new(std::thread::sleep),
        progress: Box::new(|line| println!("  {line}")),
    };
    let failed = |error: crewcraft_server::export_teams::ExportError| io::Error::other(error.to_string());
    let mut session = sign_in(options, hooks).map_err(failed)?;
    println!("Signed in. Exporting to {}", out.display());
    let report = session.export(&out).map_err(failed)?;
    drop(session);
    println!("Export written to {}", out.display());
    println!(
        "  {} conversations written, {} already there, {} messages",
        report.conversations_written, report.conversations_skipped, report.messages
    );
    println!(
        "  {} attachments downloaded, {} already there, {} not captured",
        report.files_downloaded,
        report.files_present,
        report.files_not_captured.len()
    );
    for (message, name, reason) in &report.files_not_captured {
        println!("  not captured: {name:?} (message {message}): {reason}");
    }
    if report.retries > 0 {
        println!("  {} requests were tried again after throttling or a dropped connection", report.retries);
    }
    for (conversation, reason) in &report.conversations_failed {
        println!("  failed: {conversation}: {reason}");
    }
    for (message, name, reason) in &report.files_failed {
        println!("  failed: {name:?} (message {message}): {reason}");
    }
    if !report.ok() {
        let count = report.conversations_failed.len() + report.files_failed.len();
        return Err(io::Error::other(format!("{count} parts could not be exported; run the same command again to retry them")));
    }
    println!("Next: crewcraft-server import-teams --export {} --out <new-bundle-directory>", out.display());
    Ok(())
}

/// `import` (docs/IMPORT.md, task T350b): read the bundle, import it offline, and write the report.
fn import(data: &Path, rest: &[OsString]) -> io::Result<()> {
    use crewcraft_server::import_bundle;
    let mut bundle_dir: Option<PathBuf> = None;
    let mut domains = Vec::new();
    let mut dry_run = false;
    let mut args = rest.iter();
    while let Some(flag) = args.next() {
        match text_arg(flag)? {
            "--dry-run" => dry_run = true,
            "--bundle" => {
                let value = args.next().ok_or_else(|| usage("--bundle takes a directory"))?;
                if bundle_dir.replace(PathBuf::from(value)).is_some() {
                    return Err(usage("--bundle is given twice"));
                }
            }
            "--map-domain" => {
                let value = text_arg(args.next().ok_or_else(|| usage("--map-domain takes old=new"))?)?;
                domains.push(import_bundle::parse_domain_map(value).ok_or_else(|| usage("--map-domain takes old=new, two domains"))?);
            }
            other => return Err(usage_owned(format!("unknown import option {other:?}"))),
        }
    }
    let bundle_dir = bundle_dir.ok_or_else(|| usage("import needs --bundle <directory>"))?;
    let mut bundle = import_bundle::read_bundle(&bundle_dir)?;
    bundle.map_domains(&domains);
    let (mut installation, _) = open_offline(data)?;
    let accounts = &installation.accounts;
    let has_account = |email: &str| accounts.knows(email);
    let report = installation.rooms.import(&bundle, &has_account, dry_run).map_err(lab_error)?;
    let report_path = bundle_dir.join(import_bundle::REPORT_FILE);
    fs::write(&report_path, import_bundle::report_json(&report, dry_run))?;
    print!("{}", import_bundle::summary(&report, dry_run));
    println!("Report: {}", report_path.display());
    if !report.ok() {
        return Err(io::Error::other(format!("{} parts of the bundle were refused; see {}", report.refusals.len(), report_path.display())));
    }
    Ok(())
}

fn add_member(data: &Path, room: &OsString, owner: &OsString, member: &OsString) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(running) = ControlClient::connect(data) {
        return running.add_member(text_arg(room)?, &lab_email(owner)?, &lab_email(member)?);
    }
    let (mut installation, _) = open_offline(data)?;
    let (owner, member) = (lab_email(owner)?, lab_email(member)?);
    room_admin::add(&mut installation.rooms, now_in(&Audit::open(data)), text_arg(room)?, &owner, &member).map_err(io::Error::other)
}

/// `remove-member`: the person is out of the room, which says so (task T507).
fn remove_member(data: &Path, room: &str, owner: &str, member: &str) -> io::Result<()> {
    let removed = ask_or_open!(data, running => running.remove_member(room, owner, member)?, {
        let (mut installation, _) = open_offline(data)?;
        let (accounts, rooms) = (&installation.accounts, &mut installation.rooms);
        room_admin::remove(accounts, rooms, now_in(&Audit::open(data)), room, owner, member).map_err(io::Error::other)?
    });
    println!("{member} {} {room}.", if removed { "is out of" } else { "was not in" });
    Ok(())
}

/// `group-add` and `group-remove` (task T520).
fn change_group(data: &Path, name: &str, person: &str, on: bool) -> io::Result<()> {
    let changed = ask_or_open!(data, running => running.group(name, person, on)?, {
        let (mut installation, _) = open_offline(data)?;
        let (accounts, rooms) = (&installation.accounts, &mut installation.rooms);
        group_admin::change(accounts, rooms, now_in(&Audit::open(data)), name, person, on).map_err(io::Error::other)?
    });
    let now = match (on, changed) {
        (true, true) => "is in",
        (true, false) => "was in",
        (false, true) => "is out of",
        (false, false) => "was not in",
    };
    println!("{person} {now} the group {name}.");
    Ok(())
}

/// `rule` (task T656).
fn set_rule(data: &Path, what: &str, who: &str) -> io::Result<()> {
    let changed = ask_or_open!(data, running => running.rule(what, who)?, {
        let (mut installation, _) = open_offline(data)?;
        rules_admin::set(&mut installation.rooms, now_in(&Audit::open(data)), what, who).map_err(io::Error::other)?
    });
    println!("{what}: {who}{}.", if changed { "" } else { ", as before" });
    Ok(())
}

/// `erase-removed` (task T578).
fn erase_removed(data: &Path) -> io::Result<()> {
    let work = erase::Work::begin(data)?;
    let files = ask_or_open!(data, running => running.erase_files()?, {
        let (mut installation, _) = open_offline(data)?;
        erase::files(&mut installation.rooms, now_in(&Audit::open(data))).map_err(io::Error::other)?
    });
    println!("{files} files of deleted messages are gone.");
    let Some(new) = work.rewrite(data)? else {
        println!("No removed or deleted message has any words left on this server's disk, but for those that are held.");
        return Ok(());
    };
    ask_or_open!(data, running => running.erase_journal(&new)?, {
        let (mut installation, _) = open_offline(data)?;
        erase::go_on(&mut installation.rooms, now_in(&Audit::open(data)), data, &new).map_err(io::Error::other)?;
    });
    println!("What {} removed and deleted messages said is gone from this server's disk. Backups made before still have it.", new.messages);
    Ok(())
}

/// `retention` with a period (task T577).
fn retention(data: &Path, room: Option<&str>, period: &str) -> io::Result<()> {
    let changed = ask_or_open!(data, running => running.retention(room, period)?, {
        let (mut installation, _) = open_offline(data)?;
        keeping_admin::keep(&mut installation.rooms, now_in(&Audit::open(data)), room, period).map_err(io::Error::other)?
    });
    let of = room.map_or_else(|| "The server".to_owned(), |room| format!("The room {room}"));
    let kept = match period {
        "forever" => "keeps its messages forever".to_owned(),
        keeping_admin::AS_SERVER => "keeps its messages as long as the server does".to_owned(),
        days => format!("keeps its messages for {days} days"),
    };
    println!("{of} {kept}{}.", if changed { "" } else { ", as before" });
    if changed && period != "forever" {
        println!("Older ones go for good, from a day from now on. To see how many that is: crewcraft-server retention {}", data.display());
    }
    Ok(())
}

/// `hold` (task T577).
fn hold(data: &Path, case: &str, what: (&str, &str)) -> io::Result<()> {
    let changed = ask_or_open!(data, running => running.hold(case, what)?, {
        let (mut installation, _) = open_offline(data)?;
        let (accounts, rooms) = (&installation.accounts, &mut installation.rooms);
        keeping_admin::hold(accounts, rooms, now_in(&Audit::open(data)), case, what).map_err(io::Error::other)?
    });
    println!("{} held for {case}.", if changed { "It is" } else { "It was already" });
    Ok(())
}

/// `hold-end` (task T577).
fn hold_end(data: &Path, case: &str) -> io::Result<()> {
    let ended = ask_or_open!(data, running => running.hold_end(case)?, {
        let (mut installation, _) = open_offline(data)?;
        keeping_admin::end(&mut installation.rooms, now_in(&Audit::open(data)), case).map_err(io::Error::other)?
    });
    if !ended {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("nothing is held for {case}")));
    }
    println!("Nothing is held for {case} any more. What is older than it is kept goes, from a day from now on.");
    Ok(())
}

/// `person-picture` (task T561).
fn person_picture_off(data: &Path, person: &str) -> io::Result<()> {
    let dropped = ask_or_open!(data, running => running.drop_picture(person)?, {
        let (mut installation, _) = open_offline(data)?;
        directory_admin::drop_picture(&mut installation.rooms, now_in(&Audit::open(data)), person).map_err(io::Error::other)?
    });
    println!("{person} {} profile picture.", if dropped { "no longer has a" } else { "had no" });
    Ok(())
}

/// `person-detail` (task T560).
fn person_detail(data: &Path, person: &str, field: &str, text: &str) -> io::Result<()> {
    let changed = ask_or_open!(data, running => running.person_detail(person, field, text)?, {
        let (mut installation, _) = open_offline(data)?;
        let (accounts, rooms) = (&installation.accounts, &mut installation.rooms);
        directory_admin::change(accounts, rooms, now_in(&Audit::open(data)), person, field, text).map_err(io::Error::other)?
    });
    println!("The {field} of {person} {}.", if changed { "is changed" } else { "was that already" });
    Ok(())
}

/// `people`, `rooms`, `room-members` (task T507) and `groups` (T520). A running server is asked page by page; `nothing` is said of an empty
/// list.
fn show_list(data: &Path, list: List<'_>, nothing: &str) -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut shown = String::new();
        while let Some(running) = ControlClient::connect(data) {
            let last = shown.lines().next_back().map(room_admin::start).unwrap_or_default().to_owned();
            let (lines, more) = running.list(list, &last)?;
            shown.push_str(&lines);
            if !more {
                println!("{}", if shown.is_empty() { nothing } else { &shown });
                return Ok(());
            }
            shown.push('\n');
        }
    }
    let (installation, _) = open_offline(data)?;
    let lines = room_admin::lines(&installation.accounts, &installation.rooms, list).map_err(io::Error::other)?;
    println!("{}", if lines.is_empty() { nothing.to_owned() } else { lines.join("\n") });
    Ok(())
}

/// Open the data directory for a command when no running server answers. A directory still in use gets a message that
/// says what to do.
fn open_offline(data: &Path) -> io::Result<(LabInstallation, ServerConfig)> {
    server_install::open(data, now_ms()).map_err(|error| match error.kind() {
        io::ErrorKind::WouldBlock => io::Error::new(io::ErrorKind::WouldBlock, IN_USE),
        _ => error,
    })
}

#[cfg(unix)]
const IN_USE: &str =
    "the data directory is in use by another command, or by a server that does not answer on its control socket; try again, or stop the server";
#[cfg(not(unix))]
const IN_USE: &str = "the data directory is in use by the running server; on Windows, stop the server to run this command";

fn serve(data: &Path) -> io::Result<()> {
    let (installation, config) = server_install::open(data, now_ms())?;
    if installation.rooms.cut_at_open() > 0 {
        println!("Left out the last {} bytes of rooms.journal, a record that was not written to its end", installation.rooms.cut_at_open());
    }
    // identity.toml, if present, adds sign-in through an external identity provider (task T611f). A file that does not
    // check out stops the server with the reason, rather than serving without the sign-in it asks for.
    let external = identity_config::load(data)?;
    // media.toml, if present, adds media credentials to calls and the media server's control connection (tasks
    // T360b2, T360b3). Like identity.toml, a file that does not check out stops the server.
    let media = crewcraft_server::media_link::load(data)?;
    let guest_lab = guest_lab::load(data)?;
    // apps.toml, if present, tells the apps that sign in which version they should have (task T413a). The same holds.
    let apps = AppReleases::open(data)?;
    // feedback.toml, if present, says where what people say about the app goes (task T506). The same holds.
    let feedback = crewcraft_server::feedback::load(data)?;
    // previews.toml, if present, lists the sites whose links are looked behind (task T579). The same holds.
    let links = crewcraft_server::link_previews::load(data)?;
    // appearance.toml and themes, if present, say how the organization wants the app to look (task T653). The same holds.
    let look = crewcraft_server::server_look::LookFiles::open(data)?;
    let mut options = config.serve_options();
    if media.is_some() {
        options.protocol.features |= crewcraft_proto::request::FEATURE_MEDIA;
    }
    if external.is_some() {
        // Enrolling through the provider includes the person's sign-in in the browser (task T611i).
        options.timeouts.bootstrap = options.timeouts.bootstrap.max(server_install::EXTERNAL_BOOTSTRAP_TIMEOUT);
    }
    let runtime = LabRuntime::bind_network(installation, options, &config.name, now_ms)?.with_apps(apps).with_look(look);
    let runtime = match external {
        Some(external) => {
            println!("External sign-in configured ({})", identity_config::IDENTITY_FILE);
            runtime.with_external(external)
        }
        None => runtime,
    };
    let runtime = match feedback {
        Some(feedback) => {
            println!("Feedback is passed on ({})", crewcraft_server::feedback::FEEDBACK_FILE);
            runtime.with_feedback(feedback)
        }
        None => runtime,
    };
    let runtime = match links {
        Some(links) => {
            println!("Links are looked behind ({})", crewcraft_server::link_previews::PREVIEWS_FILE);
            runtime.with_link_previews(links)
        }
        None => runtime,
    };
    let runtime = match media {
        Some((issuer, link)) => {
            println!("Media server configured ({})", crewcraft_server::media_link::MEDIA_FILE);
            runtime.with_media(issuer, link)?
        }
        None => runtime,
    };
    let runtime = match guest_lab {
        Some(guest_lab) => {
            match guest_lab.entrance() {
                Some(_) => {
                    let file = guest_lab::public::GUESTS_FILE;
                    println!("Guests' entrance listening on {} for https://{} ({file})", guest_lab.local_addr()?, guest_lab.authority());
                }
                None => println!("Lab guest lobby listening on {} ({})", guest_lab.local_addr()?, guest_lab::CONFIG_FILE),
            }
            runtime.with_guest_lab(guest_lab)
        }
        None => runtime,
    };
    // Ctrl+C, SIGTERM (how service managers stop a server) and SIGHUP end serving cleanly: the listener stops
    // accepting, open connections finish their current request, and the journals close.
    let shutdown = Arc::new(AtomicBool::new(false));
    let flag = shutdown.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::Release)).map_err(|error| io::Error::other(error.to_string()))?;
    let server = server_install::link_server(&config, server_install::read_public_port(data)?);
    // invite, room and add-member reach the running server here (T238). Without it they wait for the server to stop.
    #[cfg(unix)]
    let control = match ControlSocket::bind(data) {
        Ok(control) => Some(control),
        Err(error) => {
            eprintln!("crewcraft-server: no control socket ({error}); stop the server to run invite, room or add-member; health cannot work");
            None
        }
    };
    println!("CrewCraft listening on {} as {server}", runtime.local_addr()?);
    io::stdout().flush()?;
    #[cfg(unix)]
    let served = match control {
        Some(control) => runtime.serve_enrolled_with_control(&shutdown, control),
        None => runtime.serve_enrolled(&shutdown),
    };
    #[cfg(not(unix))]
    let served = runtime.serve_enrolled(&shutdown);
    println!("CrewCraft stopped.");
    served
}

/// Shows an invitation as the link a client opens, and its parts for typing in by hand.
/// Where an invitation is shown: the private terminal, or a new owner-only file for scripted installs (T237).
enum InvitationOut {
    Terminal(io::Stdout),
    File(PathBuf),
}

struct LinkTerminal {
    out: InvitationOut,
    server: String,
    root_sha256: [u8; 32],
    /// How invitations say people sign in: through the organization when the server has an identity provider (T611k).
    signin: Option<crewcraft_enroll::SignInWay>,
}

impl ProtectedDisplay for LinkTerminal {
    fn show(&mut self, issued: &IssuedCode<'_>) -> Result<(), DisplayFailed> {
        self.show_text(issued.email(), issued.code())
    }
}

impl LinkTerminal {
    /// Show `email`'s invitation with `code`, whether this command issued it or the running server did.
    fn show_text(&mut self, email: &str, code: &str) -> Result<(), DisplayFailed> {
        // Built the way a client reads it, so a link the client would refuse is never shown.
        let link = server_install::invitation(&self.server, code, &self.root_sha256).map_err(|_| DisplayFailed)?.with_signin(self.signin);
        let root = server_install::hex(&self.root_sha256);
        let server = &self.server;
        let text = format!("Private invitation for {email}\n{link}\nServer {server}\nCode {code}\nRoot SHA-256 {root}\n");
        match &mut self.out {
            InvitationOut::Terminal(out) => {
                out.write_all(text.as_bytes()).map_err(|_| DisplayFailed)?;
                out.flush().map_err(|_| DisplayFailed)
            }
            InvitationOut::File(path) => server_install::write_invitation_file(path, &text).map_err(|_| DisplayFailed),
        }
    }
}

fn require_private_terminal(message: &'static str) -> io::Result<()> {
    if io::stdin().is_terminal() && io::stdout().is_terminal() { Ok(()) } else { Err(io::Error::new(io::ErrorKind::PermissionDenied, message)) }
}

fn usage(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn usage_owned(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn serve_lab(state: &Path, trusted_root: &Path, port: u16) -> io::Result<()> {
    let installation = lab_admin::reopen(state, root_fingerprint(trusted_root)?, now_ms()).map_err(lab_error)?;
    let options = LabOptions {
        address: SocketAddr::from(([127, 0, 0, 1], port)),
        capacity: NonZeroUsize::new(8).unwrap_or(NonZeroUsize::MIN),
        timeouts: Timeouts {
            handshake: Duration::from_secs(10),
            sign_in: Duration::from_secs(90),
            signed_in_frame: Duration::from_secs(120),
            bootstrap: Duration::from_secs(120),
        },
        protocol: ServerSide {
            min_version: 1,
            max_version: 1,
            features: FEATURE_LIST_ROOMS
                | FEATURE_SEARCH
                | FEATURE_FILES
                | FEATURE_THREADS
                | FEATURE_REACTIONS
                | FEATURE_ARCHIVE
                | FEATURE_CALLS
                | FEATURE_FILE_LIST
                | FEATURE_PINS_SAVED
                | FEATURE_READ_STATE
                | FEATURE_GAP_REPLAY
                | FEATURE_CONTINUE
                | FEATURE_ROOM_SETTINGS
                | FEATURE_MEETINGS
                | FEATURE_GUEST_MEETINGS
                | crewcraft_proto::request::FEATURE_OLDER_MESSAGES
                | crewcraft_proto::request::FEATURE_CREATE_ROOMS
                | crewcraft_proto::request::FEATURE_DIRECT
                | crewcraft_proto::request::FEATURE_MEMBERS
                | crewcraft_proto::request::FEATURE_ROOM_DETAILS
                | crewcraft_proto::request::FEATURE_ROOM_STAMPS
                | crewcraft_proto::request::FEATURE_RENEWAL
                | crewcraft_proto::request::FEATURE_QUOTES
                | crewcraft_proto::request::FEATURE_APP_UPDATE
                | crewcraft_proto::request::FEATURE_MESSAGE_TIMES
                | crewcraft_proto::request::FEATURE_FORWARD
                | crewcraft_proto::request::FEATURE_IMPORTANCE
                | crewcraft_proto::request::FEATURE_MENTIONS
                | crewcraft_proto::request::FEATURE_MORE
                | crewcraft_proto::request::FEATURE_LONG_ADDRESSES
                | FEATURE_ACTIVITY,
            name: "CrewCraft Lab".into(),
        },
    };
    let runtime = LabRuntime::bind(installation, options, now_ms)?;
    println!("CrewCraft lab listening on {}", runtime.local_addr()?);
    runtime.serve_enrolled(&AtomicBool::new(false))
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok()).unwrap_or(0)
}
