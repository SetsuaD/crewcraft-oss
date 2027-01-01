//! CrewCraft client executable: with no arguments it opens the desktop window (`app`, task T309); `start-with-system`
//! reads or sets whether it starts when its person signs in to the computer (T355); `--version` and the loopback
//! `lab chat` and `lab call` (T454) terminal clients stay for development. On iOS the same window opens through `crewcraft::ios`
//! (task T421). `service enroll` enrolls this host as a device of a service account (task T620d), `service check`
//! asks the server whether it still admits it (task T620e), `service post` posts a message as it (task T620f),
//! `service notify` posts one in a person's own room (task T621), `service read` and `service reply` follow a room and
//! answer a message there (task T622b), and `service rooms` and `service news` follow all of its rooms (task T551).

// A release build on Windows is a GUI program: no console window opens behind it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead, Cursor, IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crewcraft::bootstrap_transport::BootstrapEndpoint;
use crewcraft::call_sound::CallDesk;
use crewcraft::device_commands;
use crewcraft::enroll_client::{FirstTotpCode, TotpSetup};
use crewcraft::group_commands::{self, COMMANDS as SERVER_GROUP_COMMANDS};
use crewcraft::lab_client::LabSession;
use crewcraft::lab_device::{LabDevice, LabDeviceKey};
use crewcraft::library_commands::{self, COMMANDS as LIBRARY_COMMANDS};
use crewcraft::library_tree::{self, Shown};
use crewcraft::look_commands::{self, COMMANDS as SERVER_LOOK_COMMANDS};
use crewcraft::look_file::{self, COMMANDS as LOOK_COMMANDS};
use crewcraft::meeting_commands;
use crewcraft::people_commands;
use crewcraft::place_commands::{self, COMMANDS as PLACE_COMMANDS};
use crewcraft::reaction_commands::{self, COMMANDS as REACTION_COMMANDS};
use crewcraft::room_commands::{self, printable};
use crewcraft::rule_commands::{self, COMMANDS as SERVER_RULE_COMMANDS};
use crewcraft::second_start;
#[cfg(not(target_os = "ios"))]
use crewcraft::second_start::Start;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::share_commands::{self, COMMANDS as SHARE_COMMANDS};
use crewcraft::signed_in::Credentials;
use crewcraft::sticker_commands::{self, COMMANDS as STICKER_COMMANDS};
use crewcraft::tab_commands::{self, COMMANDS as TAB_COMMANDS};
use crewcraft::team_commands::{self, COMMANDS as TEAM_COMMANDS};
use crewcraft::worker::{Installed, Worker, WorkerConfig};
use crewcraft_client_core::room_view::Importance;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::members::{Changes, MemberChange, MemberRole};
use crewcraft_proto::message::MAX_BODY;
use crewcraft_proto::posting::Posting;
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_proto::signin::{MAX_EMAIL_BYTES, MAX_PASSWORD_BYTES};
use zeroize::Zeroizing;

const MAX_ROOT_DER: u64 = 16 * 1024;
/// Entries the lab command accepts at the confirmation prompt before it gives up.
const CONFIRM_ATTEMPTS: u32 = 3;
/// The name in the certificate of a lab server.
const LAB_SERVER: &str = "localhost";
/// How long `service enroll` waits for the server, for its root and then for the enrollment, and `service check` for
/// its answer.
const SERVICE_ENROLL_TIMEOUT: Duration = Duration::from_secs(30);

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("crewcraft: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[OsString]) -> io::Result<()> {
    match args {
        [] => window(env::var(second_start::LINK_VARIABLE).ok().as_deref())?,
        // As the system starts it for a link the person opened in another program (T499).
        [link] if link.to_str().is_some_and(|link| link.starts_with("crewcraft://")) => {
            let link = text_arg(link)?;
            second_start::out_of_sight(link);
            window(Some(link))?
        }
        #[cfg(target_os = "ios")]
        [flag] if flag == crewcraft::ios::FOCUS_FIRST_FIELD => {
            version();
            crewcraft::ios::run(true)?;
        }
        [flag] if flag == "--version" => version(),
        [word] if word == "licenses" => read_to_the_end(licenses(None))?,
        [word, name] if word == "licenses" => read_to_the_end(licenses(Some(text_arg(name)?)))?,
        // The helper that an app being updated starts (T599).
        #[cfg(not(target_os = "ios"))]
        [word, program, package @ ..] if word == crewcraft::app_install::AFTER_UPDATE && package.len() <= 1 => {
            crewcraft::app_install::after(Path::new(program), package.first().map(Path::new))?
        }
        [word] if word == "start-with-system" => start_with_system(None)?,
        [word, choice] if word == "start-with-system" && (choice == "on" || choice == "off") => start_with_system(Some(choice == "on"))?,
        [word] if word == "sound" => sound(None)?,
        [word, kind, which] if word == "sound" => sound(Some((text_arg(kind)?, text_arg(which)?)))?,
        [lab, what, address, root_path, fingerprint, email, room, meeting @ ..]
            if lab == "lab" && (what == "chat" && meeting.is_empty() || what == "call" && meeting.len() <= 1) =>
        {
            let meeting = meeting.first().map(|number| position(text_arg(number)?)).transpose()?;
            if !io::stdin().is_terminal() || !io::stdout().is_terminal() || !io::stderr().is_terminal() {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "use a private interactive terminal"));
            }
            let address = text_arg(address)?;
            let pin = RootFingerprint::parse(text_arg(fingerprint)?).ok_or_else(|| invalid("invalid root fingerprint"))?;
            let email = text_arg(email)?;
            let room = text_arg(room)?;
            if email.is_empty() || email.len() > MAX_EMAIL_BYTES || email.chars().any(char::is_control) {
                return Err(invalid("invalid email"));
            }
            let mut root_der = Vec::new();
            File::open(Path::new(root_path))?.take(MAX_ROOT_DER + 1).read_to_end(&mut root_der)?;
            if root_der.is_empty() || root_der.len() as u64 > MAX_ROOT_DER {
                return Err(invalid("invalid trusted root certificate size"));
            }
            let endpoint = BootstrapEndpoint::new(address, LAB_SERVER, pin, &root_der).map_err(lab_error)?;
            let code = read_secret("Invitation code: ", 80)?;
            let invitation = EnrollmentCode::parse(&code).map_err(|_| invalid("invalid invitation code"))?;
            drop(code);
            let key = LabDeviceKey::generate().map_err(lab_error)?;
            let password = read_secret("New lab password: ", MAX_PASSWORD_BYTES)?;
            let device = key
                .enroll(&endpoint, &invitation, Duration::from_secs(120), "Loopback lab device", &password, confirm_setup)
                .map_err(|error| io::Error::other(error.to_string()))?;
            drop(password);
            println!("Enrollment complete. Use a newer authenticator code for the first sign-in.");
            println!("Keep this client open to retain its lab device key across server restarts.");
            let server = ServerEndpoint::new(address, LAB_SERVER, pin, &root_der).map_err(lab_error)?;
            if what == "chat" {
                chat_loop(&device, &server, email, room)?;
            } else {
                call(server, &device, email, room, meeting)?;
            }
        }
        [service, enroll, invitation, store, name] if service == "service" && enroll == "enroll" => {
            service_enroll(Path::new(invitation), Path::new(store), text_arg(name)?)?
        }
        [service, check, store] if service == "service" && check == "check" => {
            let (subject, certificate) = crewcraft::service_cli::check_keeping(Path::new(store), SERVICE_ENROLL_TIMEOUT).map_err(io::Error::other)?;
            println!("The server answered: it admits this host as {subject}.");
            certificate_note(certificate);
        }
        [service, post, store, room, key, files @ ..] if service == "service" && post == "post" => {
            let (room, key, files) = (text_arg(room)?, text_arg(key)?, attached(files)?);
            service_post(|text| crewcraft::service_cli::post_files_keeping(Path::new(store), room, key, text, &files, SERVICE_ENROLL_TIMEOUT))?
        }
        [service, notify, store, person, room_name, key] if service == "service" && notify == "notify" => {
            let (person, room_name, key) = (text_arg(person)?, text_arg(room_name)?, text_arg(key)?);
            service_post(|text| crewcraft::service_cli::notify_keeping(Path::new(store), person, room_name, key, text, SERVICE_ENROLL_TIMEOUT))?
        }
        [service, direct, store, person, key] if service == "service" && direct == "direct" => {
            let (person, key) = (text_arg(person)?, text_arg(key)?);
            service_post(|text| crewcraft::service_cli::direct_keeping(Path::new(store), person, key, text, SERVICE_ENROLL_TIMEOUT))?
        }
        [service, link, store, room, message @ ..] if service == "service" && link == "link" && message.len() <= 1 => {
            let message = message.first().map(|number| position(text_arg(number)?)).transpose()?;
            println!("{}", crewcraft::service_cli::link(Path::new(store), text_arg(room)?, message).map_err(io::Error::other)?);
        }
        [service, room, store, record, name, people @ ..] if service == "service" && room == "room" => {
            service_room(Path::new(store), text_arg(record)?, text_arg(name)?, people)?
        }
        [service, read, store, room, after] if service == "service" && read == "read" => {
            service_read(Path::new(store), text_arg(room)?, position(text_arg(after)?)?)?
        }
        [service, rooms, store] if service == "service" && rooms == "rooms" => {
            let (rooms, certificate) = crewcraft::service_cli::rooms_keeping(Path::new(store), SERVICE_ENROLL_TIMEOUT).map_err(io::Error::other)?;
            print!("{}", crewcraft::service_read_json::rooms(&rooms));
            certificate_note(certificate);
        }
        [service, news, store, places] if service == "service" && news == "news" => {
            service_news(Path::new(store), Path::new(places), crewcraft::service_news::Until::Now)?
        }
        [service, news, store, places, until] if service == "service" && news == "news" && (until == "wait" || until == "follow") => {
            use crewcraft::service_news::Until;
            service_news(Path::new(store), Path::new(places), if until == "wait" { Until::Something } else { Until::Stopped })?
        }
        [service, mail, store, rest @ ..] if service == "service" && mail == "mail" => {
            let rest = rest.iter().map(|word| text_arg(word)).collect::<io::Result<Vec<&str>>>()?;
            service_mail(Path::new(store), &rest)?
        }
        [service, webhook, store, rest @ ..] if service == "service" && webhook == "webhook" => {
            let rest = rest.iter().map(|word| text_arg(word)).collect::<io::Result<Vec<&str>>>()?;
            service_webhook(Path::new(store), &rest)?
        }
        [service, suggest, store, person, room, key, options @ ..] if service == "service" && suggest == "suggest" => {
            service_suggest(Path::new(store), text_arg(person)?, text_arg(room)?, text_arg(key)?, options)?
        }
        [service, look, store, what, rest @ ..]
            if service == "service" && look == "look" && (what == "rooms" && rest.len() < 2 || what == "room" && matches!(rest.len(), 1 | 2)) =>
        {
            service_look(Path::new(store), what == "rooms", rest)?
        }
        [service, suggestions, store, withdraw @ ..]
            if service == "service" && suggestions == "suggestions" && (withdraw.is_empty() || withdraw.len() == 2 && withdraw[0] == "withdraw") =>
        {
            let withdraw = withdraw.get(1).map(|number| position(text_arg(number)?)).transpose()?;
            let kept = crewcraft::service_cli::suggestions_keeping(Path::new(store), withdraw, SERVICE_ENROLL_TIMEOUT);
            let (told, certificate) = kept.map_err(refused_suggestion)?;
            print!("{}", crewcraft::service_read_json::suggestions(&told));
            certificate_note(certificate);
        }
        [service, reply, store, room, message, key] if service == "service" && reply == "reply" => {
            let (room, message, key) = (text_arg(room)?, position(text_arg(message)?)?, text_arg(key)?);
            service_post(|text| crewcraft::service_cli::reply_keeping(Path::new(store), room, message, key, text, SERVICE_ENROLL_TIMEOUT))?
        }
        _ => {
            eprintln!("crewcraft <crewcraft://... link>");
            eprintln!("    Open the link in the app that runs, or start it: a link to a room or a message, or an invitation.");
            eprintln!("crewcraft licenses [name]");
            eprintln!("crewcraft start-with-system [on|off]");
            eprintln!("crewcraft sound [microphone|speaker|camera <number>|system]");
            eprintln!("crewcraft sound tone|all on|off");
            eprintln!("    List the microphones and speakers for calls, the chosen ones marked *, or choose one by its number.");
            eprintln!("    CrewCraft reads the choice when it starts.");
            eprintln!("crewcraft service enroll <invitation-file> <new-store-folder> <device-name>");
            eprintln!("    Enroll this host as a device of a service account, with the invitation file the server's owner made");
            eprintln!("    (crewcraft-server service). Use - to read the invitation from standard input.");
            eprintln!("crewcraft service check <store-folder>");
            eprintln!("    Connect as the service enrolled in that folder and wait for the server's answer. It answers only while");
            eprintln!("    it admits this host; the command fails once the device is revoked or the service removed.");
            eprintln!("    Every service command but enroll also renews the host's certificate when it is in its last 30 days.");
            eprintln!("crewcraft service post <store-folder> <room> <key> [--file <file>]...");
            eprintln!("    Post the text on standard input in a room the service is in, once for the key: 1 to 64 printable");
            eprintln!("    characters of your choosing, with no space. Running it again with the same key and text posts nothing");
            eprintln!("    new. Prints the message's number and \"posted\" or \"found\", or \"refused\" and the refusal's code.");
            eprintln!("    With --file, up to 10 times, the message has these files, and the key stands for them too. The text may");
            eprintln!("    then be empty.");
            eprintln!("crewcraft service notify <store-folder> <email> <room-name> <key>");
            eprintln!("    Post the text on standard input for one person, in a room of their own with that name, once for the");
            eprintln!("    key. The server makes the room the first time. Prints what service post prints.");
            eprintln!("crewcraft service direct <store-folder> <email> <key>");
            eprintln!("    Post the text on standard input in the direct message of the service and one person, once for the key.");
            eprintln!("    People must be allowed to write to the service (crewcraft-server service-direct). Prints what service");
            eprintln!("    post prints.");
            eprintln!("crewcraft service suggest <store-folder> <email> <room> <key> [--answers <message>] [--note-file <file>]");
            eprintln!("    Suggest the text on standard input to one person as a message for that room, once for the key. Only the");
            eprintln!("    person sends it, in their own name, changed or not. The note is for them alone. The person and the service");
            eprintln!("    must have a direct message. Prints the suggestion's number and \"suggested\" or \"found\".");
            eprintln!("crewcraft service suggestions <store-folder> [withdraw <number>]");
            eprintln!("    Print what became of the service's last 100 suggestions, one JSON object a line: \"waiting\", \"later\" (the");
            eprintln!("    person sends it at a time), \"sent\" or \"dropped\". With withdraw, take back one that waits first.");
            eprintln!("crewcraft service room <store-folder> <record> <room-name> <email>...");
            eprintln!("    Make sure there is a room for a record in another system, such as a ticket, and that these people are in");
            eprintln!("    it. The record is your own name for it, 1 to 64 printable characters with no space. Prints the room's");
            eprintln!("    short name and \"made\" or \"found\", then \"absent\" and the address of each person who is not in it.");
            eprintln!("crewcraft service link <store-folder> <room> [<message>]");
            eprintln!("    Print the link that opens this room, or this message in it, in the app.");
            eprintln!("crewcraft service read <store-folder> <room> <position>");
            eprintln!("    Print the messages of a room the service may read that were posted, edited or deleted after the");
            eprintln!("    position, 0 the first time: one JSON object a line, and a last one with \"next\", the position for the");
            eprintln!("    next time, and \"more\", whether to ask again now. An owner lets a service read a room");
            eprintln!("    (crewcraft-server service-read).");
            eprintln!("crewcraft service rooms <store-folder>");
            eprintln!("    Print the rooms the service is in, one JSON object a line, and which of them it may read.");
            eprintln!("crewcraft service look <store-folder> rooms [<words>]");
            eprintln!("crewcraft service look <store-folder> room <room> [<after>]");
            eprintln!("    Print the server's rooms, the one with the newest message first, or the messages of one: the newest, or all");
            eprintln!("    after the number <after>. The service need not be in it; the server's owner lets it with service-look.");
            eprintln!("    Direct messages are not shown. One JSON object a line.");
            eprintln!("crewcraft service news <store-folder> <places-file> [wait|follow]");
            eprintln!("    Print what is new in every room the service may read, as service read does, with each message's room.");
            eprintln!("    The file keeps where it is in each room; the first time it is made. With wait, wait until there is");
            eprintln!("    something new, print it and end; with follow, go on printing until stopped.");
            eprintln!("crewcraft service reply <store-folder> <room> <message-number> <key>");
            eprintln!("    Post the text on standard input in a room the service may read, as an answer to that message, once for");
            eprintln!("    the key. Prints what service post prints.");
            eprintln!("crewcraft service webhook <store-folder> add <name> <room> [--text <place>]...");
            eprintln!("crewcraft service webhook <store-folder> list|remove <name>");
            eprintln!("    Make an address that posts what a program sends to it in that room, and print the end of it, which is shown");
            eprintln!("    only then. The program sends plain text, or JSON with the text in \"text\" or at the places given, such as");
            eprintln!("    --text /alert/title. Whoever has the address can post, and do nothing else.");
            eprintln!("crewcraft service webhook <store-folder> listen <address:port> [--behind-proxy]");
            eprintln!("    Answer those addresses until stopped, such as http://127.0.0.1:8190/<the end>. Only this computer's own");
            eprintln!("    addresses are taken, but for --behind-proxy: then a proxy with a certificate must stand in front.");
            eprintln!("crewcraft service mail <store-folder> add <name> <room> --from <address>|@<domain>...");
            eprintln!("crewcraft service mail <store-folder> list|remove <name>");
            eprintln!("    Post the mail that these senders write to <name>@ your mail domain in that room, with its files.");
            eprintln!("crewcraft service mail <store-folder> listen <address:port> [--from-server <number>]...");
            eprintln!("    Take that mail from the mail server until stopped. Only this computer may bring it, and the servers named.");
            eprintln!("crewcraft lab chat <loopback-address> <root.der> <root-sha256> <email> <room>");
            eprintln!("crewcraft lab call <loopback-address> <root.der> <root-sha256> <email> <room> [<meeting>]");
            eprintln!("    Start the call of a room or join the one there is, or join a meeting by its number, with this computer's");
            eprintln!("    microphone and speaker (crewcraft sound). In the call: {}.", crewcraft::call_command::COMMANDS);
            return Err(invalid("unknown command"));
        }
    }
    Ok(())
}

/// `sound` (task T452): the choice of the dialog in the window, for this computer.
fn sound(change: Option<(&str, &str)>) -> io::Result<()> {
    let dir = crewcraft::app::data_dir().ok_or_else(|| io::Error::other("this computer has no user data folder"))?;
    let devices = crewcraft::call_sound::system_devices();
    print!("{}", crewcraft::sound_file::command(&dir, devices.as_ref(), change).map_err(io::Error::other)?);
    Ok(())
}

/// `service enroll` (task T620d). The invitation holds a one-time code, so it comes from a file or standard input,
/// never from the command line, where other accounts on the host could read it.
fn service_enroll(invitation: &Path, store: &Path, device_name: &str) -> io::Result<()> {
    let link = if invitation == Path::new("-") {
        crewcraft::service_cli::read_invitation(&mut io::stdin().lock())
    } else {
        crewcraft::service_cli::read_invitation(&mut File::open(invitation)?)
    }
    .map_err(io::Error::other)?;
    let enrolled = crewcraft::service_cli::enroll(&link, store, device_name, SERVICE_ENROLL_TIMEOUT).map_err(io::Error::other)?;
    println!("Enrolled as {}. The device record is {} (it holds the private key; keep it owner-only).", enrolled.subject, enrolled.record.display());
    Ok(())
}

/// `service post` (task T620f), `service notify` (task T621), `service direct` (task T552) and `service reply` (task T622b), which `send`
/// tells apart. The text comes from standard
/// input, so it can be long and is in no command line. The line ends at its end are not part of the message. A refusal
/// prints its code too, for a program that runs the command and must tell one from another.
fn service_post(
    send: impl FnOnce(&str) -> Result<(crewcraft::service_cli::Posted, crewcraft::service_cli::Certificate), crewcraft::service_cli::ServiceError>,
) -> io::Result<()> {
    let text = crewcraft::service_cli::read_text(&mut io::stdin().lock()).map_err(io::Error::other)?;
    let (posted, certificate) = send(&text).map_err(|error| {
        if let crewcraft::service_cli::ServiceError::NotPosted(code) = error {
            println!("refused {code}");
        }
        io::Error::other(error)
    })?;
    println!("{} {}", posted.cursor, if posted.found { "found" } else { "posted" });
    certificate_note(certificate);
    Ok(())
}

/// The files of `service post` (task T635), from its options.
fn attached(options: &[std::ffi::OsString]) -> io::Result<Vec<std::path::PathBuf>> {
    let mut files = Vec::new();
    for option in options.chunks(2) {
        match option {
            [name, file] if name == "--file" => files.push(file.into()),
            _ => return Err(invalid("the one option is --file <file>")),
        }
    }
    let most = crewcraft_proto::request::MAX_POST_FILES;
    if files.len() > most { Err(invalid("a message has at most 10 files")) } else { Ok(files) }
}

/// `service suggest` (task T553). The text comes from standard input and the note from a file, so neither is in a command line.
fn service_suggest(store: &Path, person: &str, room: &str, key: &str, options: &[std::ffi::OsString]) -> io::Result<()> {
    use crewcraft_proto::suggestions::{MAX_NOTE, Suggest};
    let mut suggest = Suggest { person: person.into(), room: room.into(), quoted: None, key: key.into(), text: String::new(), note: String::new() };
    let mut options = options.iter();
    while let Some(option) = options.next() {
        let value = options.next().ok_or_else(|| invalid("--answers needs a message's number, and --note-file a file"))?;
        match option.to_str() {
            Some("--answers") => suggest.quoted = Some(position(text_arg(value)?)?),
            Some("--note-file") => {
                File::open(Path::new(value))?.take(MAX_NOTE as u64 + 1).read_to_string(&mut suggest.note)?;
                if suggest.note.len() > MAX_NOTE {
                    return Err(invalid("the note is longer than 2048 bytes"));
                }
            }
            _ => return Err(invalid("the options are --answers <message> and --note-file <file>")),
        }
    }
    suggest.text = crewcraft::service_cli::read_text(&mut io::stdin().lock()).map_err(io::Error::other)?;
    let (made, certificate) = crewcraft::service_cli::suggest_keeping(store, suggest, SERVICE_ENROLL_TIMEOUT).map_err(refused_suggestion)?;
    println!("{} {}", made.cursor, if made.found { "found" } else { "suggested" });
    certificate_note(certificate);
    Ok(())
}

/// A refusal prints its code, as `service_post`.
fn refused_suggestion(error: crewcraft::service_cli::ServiceError) -> io::Error {
    if let crewcraft::service_cli::ServiceError::NotSuggested(code) = error {
        println!("refused {code}");
    }
    io::Error::other(error)
}

/// `service room` (task T494): the room of a record, for a program. A refusal prints its code, as `service_post`.
fn service_room(store: &Path, record: &str, name: &str, people: &[std::ffi::OsString]) -> io::Result<()> {
    use crewcraft::service_cli::{ServiceError, room_keeping};
    let people = people.iter().map(|person| text_arg(person).map(str::to_owned)).collect::<io::Result<Vec<_>>>()?;
    let (linked, certificate) = room_keeping(store, record, name, &people, SERVICE_ENROLL_TIMEOUT).map_err(|error| {
        if let ServiceError::NoRoom(code) = error {
            println!("refused {code}");
        }
        io::Error::other(error)
    })?;
    print!("{}", crewcraft::service_cli::room_lines(&linked));
    certificate_note(certificate);
    Ok(())
}

/// `service read` (task T622b): what changed in the room, for a program. It prints everything or, when it fails, nothing
/// but the refusal's code.
fn service_read(store: &Path, room: &str, after: u64) -> io::Result<()> {
    use crewcraft::service_cli::{ServiceError, read_keeping};
    let (read, certificate) = read_keeping(store, room, after, SERVICE_ENROLL_TIMEOUT).map_err(|error| {
        if let ServiceError::NotRead(code) = error {
            print!("{}", crewcraft::service_read_json::refused(code));
        }
        io::Error::other(error)
    })?;
    print!("{}", crewcraft::service_read_json::lines(&read));
    certificate_note(certificate);
    Ok(())
}

/// `service look` (task T554): the server's rooms, or what is written in one. It prints everything or nothing but the
/// refusal's code.
fn service_look(store: &Path, rooms: bool, rest: &[std::ffi::OsString]) -> io::Result<()> {
    use crewcraft::service_cli::{ServiceError, every_room_keeping, look_keeping};
    use crewcraft::service_read_json as print;
    let first = rest.first().map(|word| text_arg(word)).transpose()?.unwrap_or_default();
    let after = rest.get(1).map(|number| position(text_arg(number)?)).transpose()?;
    let shown = if rooms {
        every_room_keeping(store, first, SERVICE_ENROLL_TIMEOUT).map(|(rooms, certificate)| (print::every_room(&rooms), certificate))
    } else {
        look_keeping(store, first, after, SERVICE_ENROLL_TIMEOUT).map(|(looked, certificate)| (print::look(&looked), certificate))
    };
    let (lines, certificate) = shown.map_err(|error| {
        if let ServiceError::NotLooked(code) = error {
            print!("{}", print::refused(code));
        }
        io::Error::other(error)
    })?;
    print!("{lines}");
    certificate_note(certificate);
    Ok(())
}

/// `service news` (task T551): what is new in all rooms, for a program. What a log should have goes to standard error.
fn service_news(store: &Path, places: &Path, until: crewcraft::service_news::Until) -> io::Result<()> {
    use crewcraft::service_news::{Note, follow};
    let mut note = |note: Note| match note {
        Note::Lost(error) => eprintln!("Not connected, trying again: {error}."),
        Note::Back => eprintln!("Connected again."),
        Note::Certificate(certificate) => certificate_note(certificate),
    };
    follow(store, places, until, SERVICE_ENROLL_TIMEOUT, &mut io::stdout(), &mut note).map_err(io::Error::other)
}

/// `service mail` (task T636). What a log should have goes to standard error, a line for each mail.
fn service_mail(store: &Path, rest: &[&str]) -> io::Result<()> {
    use crewcraft::service_mail::{add, list, listen, remove, serve};
    let values = |options: &[&str], name: &str, usage: &'static str| {
        let (options, left) = options.as_chunks::<2>();
        if !left.is_empty() || options.iter().any(|[option, _]| *option != name) {
            return Err(invalid(usage));
        }
        Ok(options.iter().map(|[_, value]| (*value).to_owned()).collect::<Vec<String>>())
    };
    match rest {
        ["add", name, room, options @ ..] => {
            let senders = values(options, "--from", "service mail <store-folder> add <name> <room> --from <address>|@<domain>...")?;
            add(store, name, room, &senders).map_err(io::Error::other)?;
            println!("Mail to {name}@ from {} is posted in {room} where service mail listens.", senders.join(", "));
        }
        ["remove", name] => {
            remove(store, name).map_err(io::Error::other)?;
            println!("{name} is removed. Mail to it is refused.");
        }
        ["list"] => {
            for mailbox in list(store).map_err(io::Error::other)? {
                println!("{} {} {}", mailbox.name, mailbox.room, mailbox.senders.join(" "));
            }
        }
        ["listen", address, options @ ..] => {
            let address = address.parse().map_err(|_| invalid("the address is a number and a port, such as 127.0.0.1:2525"))?;
            let servers = values(options, "--from-server", "service mail <store-folder> listen <address:port> [--from-server <number>]...")?;
            let servers: Vec<_> = servers
                .iter()
                .map(|server| server.parse())
                .collect::<Result<_, _>>()
                .map_err(|_| invalid("--from-server takes a number, such as 192.0.2.25"))?;
            list(store).map_err(io::Error::other)?;
            let listener = listen(address, &servers).map_err(io::Error::other)?;
            println!("Taking mail on {}", listener.local_addr()?);
            serve(&listener, servers, store, SERVICE_ENROLL_TIMEOUT, service_note);
        }
        _ => return Err(invalid("service mail <store-folder> add|list|remove|listen")),
    }
    Ok(())
}

/// A line of the log of a service that listens.
fn service_note(note: crewcraft::service_webhook::Note) {
    use crewcraft::service_webhook::Note;
    match note {
        Note::Used(name, Ok(posted)) => eprintln!("{name}: message {}{}", posted.cursor, if posted.found { ", which was there" } else { "" }),
        Note::Used(name, Err(why)) => eprintln!("{name}: {why}"),
        Note::Unread(error) => eprintln!("A connection was closed: {error}."),
        Note::Admitted => eprintln!("The server answers this service."),
        Note::NotAdmitted(error) => eprintln!("What is sent now is not posted: {error}."),
        Note::Certificate(certificate) => certificate_note(certificate),
    }
}

/// `service webhook` (task T564). What a log should have goes to standard error, a line for each message.
fn service_webhook(store: &Path, rest: &[&str]) -> io::Result<()> {
    use crewcraft::service_webhook::{add, list, listen, remove, serve};
    match rest {
        ["add", name, room, options @ ..] => {
            let (options, left) = options.as_chunks::<2>();
            if !left.is_empty() || options.iter().any(|[option, _]| *option != "--text") {
                return Err(invalid("service webhook <store-folder> add <name> <room> [--text <place>]..."));
            }
            let places: Vec<String> = options.iter().map(|[_, place]| (*place).to_owned()).collect();
            println!("/{}", add(store, name, room, &places).map_err(io::Error::other)?);
            eprintln!("This end of the address is shown only now. Whoever has it can post in {room}.");
        }
        ["remove", name] => {
            remove(store, name).map_err(io::Error::other)?;
            println!("{name} is removed. Its address does nothing any more.");
        }
        ["list"] => {
            for webhook in list(store).map_err(io::Error::other)? {
                println!("{} {} {}", webhook.name, webhook.room, webhook.places.join(" "));
            }
        }
        ["listen", address, proxy @ ..] if proxy.is_empty() || proxy == ["--behind-proxy"] => {
            let address = address.parse().map_err(|_| invalid("the address is a number and a port, such as 127.0.0.1:8190"))?;
            list(store).map_err(io::Error::other)?;
            let listener = listen(address, !proxy.is_empty()).map_err(io::Error::other)?;
            println!("Listening for webhooks on http://{}/", listener.local_addr()?);
            serve(&listener, store, SERVICE_ENROLL_TIMEOUT, service_note);
        }
        _ => return Err(invalid("service webhook <store-folder> add|list|remove|listen")),
    }
    Ok(())
}

/// A position in a room, or a message's number, which is one.
fn position(text: &str) -> io::Result<u64> {
    text.parse().map_err(|_| invalid("a position or a message number is a whole number"))
}

/// Say what became of the service's certificate (task T620h), on standard error: a script reads the command's own
/// answer from standard output. A certificate that was not renewed is a warning, not a failure of the command.
fn certificate_note(certificate: crewcraft::service_cli::Certificate) {
    use crewcraft::service_cli::Certificate;
    match certificate {
        Certificate::NotDue => {}
        Certificate::Renewed { .. } => eprintln!("crewcraft: this host's certificate was renewed and saved."),
        Certificate::NotRenewed(why) => {
            eprintln!("crewcraft: warning: this host's certificate is due for renewal and was not renewed: {why}.");
            eprintln!("    The next service command asks again. If this warning stays, enroll this host again before the");
            eprintln!("    certificate runs out (the server's owner makes a new invitation with crewcraft-server service-code).");
        }
    }
}

/// The app's icon, decoded for the window title bar and task bar.
#[cfg(not(target_os = "ios"))]
fn icon() -> Option<eframe::egui::IconData> {
    let decoder = png::Decoder::new(Cursor::new(&include_bytes!("../../../assets/icon/crewcraft.png")[..]));
    let mut reader = decoder.read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    rgba.truncate(info.buffer_size());
    Some(eframe::egui::IconData { rgba, width: info.width, height: info.height })
}

/// On iOS: the version line (it shows in the app's log), then the window, which never returns.
#[cfg(target_os = "ios")]
fn window(_link: Option<&str>) -> io::Result<()> {
    version();
    crewcraft::ios::run(false)
}

#[cfg(not(target_os = "ios"))]
fn window(link: Option<&str>) -> io::Result<()> {
    let start = crewcraft::app::data_dir().map(|dir| second_start::start(&dir, link, second_start::PATIENCE));
    let running = match start {
        Some(Start::HandedOver) => return Ok(()),
        Some(Start::First(running)) => Some(running),
        Some(Start::Unknown) | None => None,
    };
    // wgpu first: on Windows it uses Direct3D 12, which falls back to the WARP software renderer when there is no GPU
    // driver (VMs, remote desktops), where only OpenGL 1.1 exists. OpenGL (glow) is the fallback if wgpu cannot start.
    match open_window(eframe::Renderer::Wgpu, link, running.as_ref()) {
        Ok(()) => Ok(()),
        Err(first) => {
            open_window(eframe::Renderer::Glow, link, running.as_ref()).map_err(|second| io::Error::other(format!("{first}; then {second}")))
        }
    }
}

#[cfg(not(target_os = "ios"))]
fn open_window(renderer: eframe::Renderer, link: Option<&str>, running: Option<&second_start::Running>) -> io::Result<()> {
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("CrewCraft")
        .with_app_id("crewcraft")
        .with_inner_size([960.0, 600.0])
        .with_min_inner_size([520.0, 360.0]);
    if let Some(icon) = icon() {
        viewport = viewport.with_icon(icon);
    }
    // In the middle of the screen, and short enough for a small laptop's (1366 by 768): where Windows puts a window by itself, its
    // lower part, with the message box, can be behind the taskbar.
    let options = eframe::NativeOptions { viewport, renderer, centered: true, ..Default::default() };
    let join = crewcraft::app::join_from_link(crewcraft::app::JOIN_TIMEOUT);
    let (link, running) = (link.map(str::to_owned), running.cloned());
    let app = move |creation: &eframe::CreationContext<'_>| {
        let mut app = crewcraft::app::DesktopApp::new(&creation.egui_ctx, join);
        if let Some(running) = &running {
            app.listen(&creation.egui_ctx, running);
        }
        if let Some(link) = &link {
            app.open_link(link);
        }
        Ok(Box::new(app) as Box<dyn eframe::App>)
    };
    eframe::run_native("CrewCraft", options, Box::new(app)).map_err(|error| io::Error::other(format!("{renderer:?}: {error}")))
}

fn version() {
    let (major, minor) = crewcraft_client_core::PROTOCOL_VERSION;
    // The release version `cargo xtask` stamps the build with, or the workspace's 0.0.0 for an unstamped build.
    println!("crewcraft {} (protocol {major}.{minor})", option_env!("CREWCRAFT_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")));
}

/// Name the software in this program with its license, or print the license texts of `name`, as the About dialog does (T471).
fn licenses(name: Option<&str>) -> io::Result<()> {
    let list = crewcraft_desktop_ui::licenses::licenses(&crewcraft::license_files::read);
    if list.is_empty() {
        return Err(io::Error::other("this copy came without its license files; every package of CrewCraft has them"));
    }
    let mut out = io::stdout().lock();
    let Some(name) = name else {
        return list.iter().try_for_each(|license| writeln!(out, "{}: {}", license.name, license.license));
    };
    // Named with or without its version.
    let mut wanted = list.iter().filter(|license| license.name == name || license.name.split(' ').next() == Some(name)).peekable();
    if wanted.peek().is_none() {
        return Err(io::Error::other(format!("nothing in CrewCraft is called {name:?}; `crewcraft licenses` lists all names")));
    }
    wanted.try_for_each(|license| writeln!(out, "{}: {}\n\n{}\n", license.name, license.license, license.text))
}

/// Whoever reads the output, such as `head`, may stop before its end: that is no failure.
fn read_to_the_end(printed: io::Result<()>) -> io::Result<()> {
    printed.or_else(|error| if error.kind() == io::ErrorKind::BrokenPipe { Ok(()) } else { Err(error) })
}

/// Say whether CrewCraft starts when its person signs in to this computer, after turning that on or off when
/// `change` says so (T355). The tray menu's check item does the same.
fn start_with_system(change: Option<bool>) -> io::Result<()> {
    let failed = |reason: String| io::Error::other(format!("start with the system: {reason}"));
    let autostart = crewcraft_autostart::Autostart::for_this_app().map_err(failed)?;
    if let Some(on) = change {
        autostart.set(on).map_err(failed)?;
    }
    let on = autostart.is_on().map_err(failed)?;
    println!("CrewCraft starts when you sign in to this computer: {}", if on { "on" } else { "off" });
    Ok(())
}

fn text_arg(arg: &OsString) -> io::Result<&str> {
    arg.to_str().ok_or_else(|| invalid("invalid text argument"))
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}

fn lab_error(error: impl std::fmt::Debug) -> io::Error {
    io::Error::other(format!("{error:?}"))
}

#[cfg(target_os = "linux")]
fn terminal_password(prompt: &str) -> io::Result<String> {
    use nix::sys::signal::{SigSet, SigmaskHow, Signal};
    use nix::sys::termios::{FlushArg, tcflush};

    let config = rpassword::ConfigBuilder::new().input_file_path("/dev/stdin").output_writer(io::stderr()).build();
    let mut interrupts = SigSet::empty();
    interrupts.add(Signal::SIGINT);

    // The prompt raises SIGINT on this thread before dropping its terminal guard.
    // Defer delivery until the guard restores the terminal and failed input is discarded.
    let previous_mask = interrupts.thread_swap_mask(SigmaskHow::SIG_BLOCK)?;
    let result = rpassword::prompt_password_with_config(prompt, config);
    let discarded = if result.is_err() { tcflush(io::stdin(), FlushArg::TCIFLUSH) } else { Ok(()) };
    previous_mask.thread_set_mask()?;
    discarded?;
    result
}

#[cfg(not(target_os = "linux"))]
fn terminal_password(prompt: &str) -> io::Result<String> {
    rpassword::prompt_password(prompt)
}

fn read_secret(prompt: &str, limit: usize) -> io::Result<Zeroizing<String>> {
    let value = Zeroizing::new(terminal_password(prompt)?);
    if value.is_empty() || value.len() > limit || value.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return Err(invalid("invalid credential length or characters"));
    }
    Ok(value)
}

fn confirm_setup(setup: TotpSetup<'_>, deadline: Instant) -> Option<FirstTotpCode> {
    if Instant::now() >= deadline {
        return None;
    }
    if setup.existing_account() {
        eprintln!("You have an account on this server. Use the authenticator you already have for it.");
        return typed_code(deadline);
    }
    let query = setup.protected_uri().split_once('?')?.1;
    let key = query.split('&').find_map(|item| item.strip_prefix("secret="))?;
    if key.is_empty() || key.len() > 128 || !key.bytes().all(|byte| byte.is_ascii_uppercase() || (b'2'..=b'7').contains(&byte)) {
        return None;
    }
    {
        let mut display = io::stderr().lock();
        writeln!(display, "Add a time-based account in your authenticator. Enter this setup key manually.").ok()?;
        writeln!(display, "{key}").ok()?;
        display.flush().ok()?;
    }
    typed_code(deadline)
}

fn typed_code(deadline: Instant) -> Option<FirstTotpCode> {
    // A mistyped entry is asked again here, before anything is sent; the server sees one code.
    // Ctrl+C or a closed terminal still cancels at once.
    for attempt in 1..=CONFIRM_ATTEMPTS {
        let typed = Zeroizing::new(terminal_password("Authenticator confirmation code: ").ok()?);
        if Instant::now() >= deadline {
            return None;
        }
        if let Some(code) = FirstTotpCode::parse(typed.trim().to_owned()) {
            return Some(code);
        }
        if attempt < CONFIRM_ATTEMPTS {
            eprintln!("Enter the 6-digit code your authenticator shows now.");
        }
    }
    eprintln!("That was not a 6-digit code.");
    None
}

/// `lab call` (task T454): a call with the devices chosen for this computer, for the lab device just enrolled.
fn call(server: ServerEndpoint, device: &LabDevice<'_>, email: &str, room: &str, meeting: Option<u64>) -> io::Result<()> {
    let choice = crewcraft::app::data_dir().as_deref().map_or_else(|| Ok(Default::default()), crewcraft::sound_file::load);
    let choice = choice.map_err(io::Error::other)?;
    let desk = CallDesk::new(crewcraft::call_sound::system_devices(), choice);
    let installed = Installed { sound: Some(Arc::new(desk)), ..Installed::kept_nowhere() };
    let worker = Worker::start_installed(server, device.identity(), WorkerConfig::default(), installed, || {})?;
    let password = read_secret("Password: ", MAX_PASSWORD_BYTES)?;
    let code = read_secret("Current authenticator code: ", 6)?;
    let credentials = Credentials::new(email, &password, &code).ok_or_else(|| invalid("invalid credentials"))?;
    let (typed, lines) = mpsc::channel();
    // It ends with the program: a read of the terminal cannot be stopped.
    std::thread::spawn(move || io::stdin().lines().map_while(Result::ok).all(|line| typed.send(line).is_ok()));
    crewcraft::call_command::join(&worker, credentials, room, meeting, &lines, &mut |line| println!("{line}")).map_err(io::Error::other)
}

fn chat_loop(device: &LabDevice<'_>, endpoint: &ServerEndpoint, email: &str, room: &str) -> io::Result<()> {
    let server = LAB_SERVER;
    let mut session = None;
    println!("Type signin to connect.");
    let mut place = room.to_owned();
    loop {
        let room = place.as_str();
        print!("crewcraft> ");
        io::stdout().flush()?;
        let mut line = String::new();
        let read = io::stdin().lock().take((MAX_BODY + 32) as u64).read_line(&mut line)?;
        if read == 0 || line.trim_end() == "quit" {
            return Ok(());
        }
        if !line.ends_with('\n') {
            return Err(invalid("command is too long"));
        }
        let command = line.trim_end_matches(['\r', '\n']);
        if command == "signin" {
            let password = read_secret("Lab password: ", MAX_PASSWORD_BYTES)?;
            let code = read_secret("Current authenticator code: ", 6)?;
            let input = Zeroizing::new(format!("{email}\n{}\n{}\n", password.as_str(), code.as_str()).into_bytes());
            match device.open_session(&mut Cursor::new(input.as_slice())) {
                Ok(open) => {
                    session = Some(open);
                    println!("Signed in.");
                    println!(
                        "Commands: post <message>, important <message>, urgent <message>, edit <cursor> <message>, delete <cursor>, forward <cursor> <room>, {PLACE_COMMANDS}, {MEMBER_COMMANDS}, {ROOM_COMMANDS}, {TEAM_COMMANDS}, {LIBRARY_COMMANDS}, {STICKER_COMMANDS}, {LOOK_COMMANDS}, {SERVER_LOOK_COMMANDS}, {SERVER_RULE_COMMANDS}, {SERVER_GROUP_COMMANDS}, {TAB_COMMANDS}, {REACTION_COMMANDS}, {SHARE_COMMANDS}, {}, {}, quit.",
                        room_commands::COMMANDS,
                        meeting_commands::COMMANDS
                    );
                }
                Err(error) => eprintln!("Sign-in failed ({error:?}). Try a fresh code."),
            }
        } else if let Some(active) = &mut session {
            if let Some(message) = command.strip_prefix("post ") {
                match active.post(room, message) {
                    Ok(cursor) => println!("Sent at {cursor}."),
                    Err(error) => eprintln!("Post failed ({error:?})."),
                }
            } else if let Some((importance, message)) = marked_message(command) {
                match active.marked(importance, |active| active.post(room, message)) {
                    Ok(cursor) => println!("Sent at {cursor}."),
                    Err(error) => eprintln!("Post failed ({}).", rule_commands::why(&error)),
                }
            } else if let Some(arguments) = command.strip_prefix("edit ") {
                if let Some((cursor, message)) = arguments.split_once(' ')
                    && let Ok(target @ 1..) = cursor.parse::<u64>()
                {
                    match active.edit(room, target, message) {
                        Ok(cursor) => println!("Edited {target} at {cursor}."),
                        Err(error) => eprintln!("Edit failed ({}).", rule_commands::why(&error)),
                    }
                } else {
                    eprintln!("Use edit <cursor> <message>.");
                }
            } else if let Some(cursor) = command.strip_prefix("delete ") {
                if let Ok(target @ 1..) = cursor.parse::<u64>() {
                    match active.delete(room, target) {
                        Ok(cursor) => println!("Deleted {target} at {cursor}."),
                        Err(error) => eprintln!("Delete failed ({}).", rule_commands::why(&error)),
                    }
                } else {
                    eprintln!("Use delete <cursor>.");
                }
            } else if let Some(arguments) = command.strip_prefix("forward ") {
                forward_command(active, room, arguments);
            } else if command == "members" {
                match active.list_members(room) {
                    Ok(members) => {
                        for (person, role) in &members.people {
                            let service = crewcraft_proto::service::name_of(person).is_some();
                            let posts = match active.posters().contains(person) {
                                true if !service => " (allowed to post)",
                                false if service && active.allows_posters() => " (only suggests messages)",
                                _ => "",
                            };
                            println!("{} {}{posts}", role_word(*role), printable(person));
                        }
                        let more = if members.more { ", and more" } else { "" };
                        println!("{} people{more}. {}", members.people.len(), changes_sentence(active, room, members.changes));
                    }
                    Err(error) => eprintln!("Members failed ({error:?})."),
                }
            } else if let Some(arguments) = command.strip_prefix("member ") {
                member_command(active, room, arguments);
            } else if command == "room" {
                room_command(active, room);
            } else if let Some(name) = command.strip_prefix("rename ") {
                describe_command(active, room, Detail::Name, name.trim());
            } else if let Some(topic) = command.strip_prefix("topic").filter(|rest| rest.is_empty() || rest.starts_with(' ')) {
                describe_command(active, room, Detail::Topic, topic.trim());
            } else if command == "archive" {
                describe_command(active, room, Detail::Archived, ARCHIVED);
            } else if command == "restore" {
                describe_command(active, room, Detail::Archived, "");
            } else if let Some(who) = command.strip_prefix("posting ") {
                match POSTING.iter().find(|(word, _, _)| *word == who.trim()) {
                    Some((_, rule, _)) => describe_command(active, room, Detail::Posting, rule.text()),
                    None => eprintln!("Use posting everyone, posting replies (admins start posts, everyone replies) or posting admins."),
                }
            } else if command == "library open" {
                open_libraries(active)?;
            } else if let Some(answer) = place_commands::run(active, command) {
                match answer {
                    Ok(done) => {
                        println!("{}", done.says);
                        place = done.to.unwrap_or(place);
                    }
                    Err(why) => eprintln!("{why}"),
                }
            } else if let Some(answer) = room_commands::run(active, room, command)
                .or_else(|| team_commands::run(active, room, command))
                .or_else(|| library_commands::run(active, room, command))
                .or_else(|| sticker_commands::run(active, room, command))
                .or_else(|| look_file::run(active, command))
                .or_else(|| tab_commands::run(active, room, command))
                .or_else(|| reaction_commands::run(active, room, command))
                .or_else(|| share_commands::run(active, server, room, command))
                .or_else(|| meeting_commands::run_file(active, server, command))
                .or_else(|| meeting_commands::run(active, room, command))
                .or_else(|| device_commands::invite(active, endpoint, command))
                .or_else(|| device_commands::run(active, command))
                .or_else(|| people_commands::run(active, endpoint, command))
                .or_else(|| look_commands::run(active, endpoint, command))
                .or_else(|| rule_commands::run(active, endpoint, command))
                .or_else(|| group_commands::run(active, endpoint, command))
            {
                match answer {
                    Ok(said) => println!("{said}"),
                    Err(why) => eprintln!("{why}"),
                }
            } else {
                println!(
                    "Commands: post <message>, important <message>, urgent <message>, edit <cursor> <message>, delete <cursor>, forward <cursor> <room>, {PLACE_COMMANDS}, {MEMBER_COMMANDS}, {ROOM_COMMANDS}, {TEAM_COMMANDS}, {LIBRARY_COMMANDS}, {STICKER_COMMANDS}, {LOOK_COMMANDS}, {SERVER_LOOK_COMMANDS}, {SERVER_RULE_COMMANDS}, {SERVER_GROUP_COMMANDS}, {TAB_COMMANDS}, {REACTION_COMMANDS}, {SHARE_COMMANDS}, {}, {}, {}, {}, signin, quit.",
                    room_commands::COMMANDS,
                    meeting_commands::COMMANDS,
                    device_commands::COMMANDS,
                    people_commands::COMMANDS
                );
            }
        } else {
            println!("Type signin to connect.");
        }
    }
}

/// `library open` (task T549): the person's libraries in the file manager of this computer, until Enter is pressed.
fn open_libraries(active: &mut LabSession) -> io::Result<()> {
    if !active.libraries_offered() {
        eprintln!("This server has no libraries.");
        return Ok(());
    }
    let shown = Shown::start((crewcraft::local_clock::clock().now_ms)())?;
    println!("Your libraries are at {}", shown.place());
    println!("Open that in the file manager. Any program that has the address can read and change them as you. Press Enter to end it.");
    let enter = std::thread::spawn(|| io::stdin().lock().read_line(&mut String::new()));
    let served = library_tree::serve(active, &shown.jobs, &mut || enter.is_finished());
    drop(shown);
    match served {
        Ok(()) => println!("They are not shown any more."),
        Err(error) => eprintln!("They are not shown any more: the connection was lost ({error:?}). Press Enter."),
    }
    enter.join().map_err(|_| io::Error::other("the terminal could not be read"))?.map(|_| ())
}

const MEMBER_COMMANDS: &str = "members, member add|remove|member|admin|owner|allow|disallow <email>";
const ROOM_COMMANDS: &str = "room, rename <name>, topic [<text>], archive, restore, posting everyone|replies|admins";
/// Who can write in a room (T521): the word for it, the rule, and what `room` says of it.
const POSTING: [(&str, Posting, &str); 3] = [
    ("everyone", Posting::Everyone, ""),
    ("replies", Posting::Replies, " Only admins start posts; everyone can reply."),
    ("admins", Posting::Admins, " Only admins write in it."),
];

/// `important <message>` or `urgent <message>`: a marked message (T441).
fn marked_message(command: &str) -> Option<(Importance, &str)> {
    let (word, message) = command.split_once(' ')?;
    match word {
        "important" => Some((Importance::Important, message)),
        "urgent" => Some((Importance::Urgent, message)),
        _ => None,
    }
}

/// `forward <cursor> <room>`: copy a message of this room, with its files, to another room (T440).
fn forward_command(active: &mut LabSession, room: &str, arguments: &str) {
    let Some((Ok(target @ 1..), to)) = arguments.split_once(' ').map(|(cursor, to)| (cursor.parse::<u64>(), to.trim())) else {
        return eprintln!("Use forward <cursor> <room>.");
    };
    match active.forward(room, target, to) {
        Ok(cursor) => println!("Forwarded {target} to {} at {cursor}.", printable(to)),
        Err(error) => eprintln!("Forward failed ({error:?})."),
    }
}

/// `room`: the room's name and topic, whether it is archived and who can write in it, as the server lists them now.
fn room_command(active: &mut LabSession, room: &str) {
    if !active.describes_rooms() {
        return eprintln!("This server does not name rooms or keep topics.");
    }
    if let Err(error) = active.list_rooms() {
        return eprintln!("Room failed ({error:?}).");
    }
    let archived = if active.archived_rooms().contains(room) { " The room is archived." } else { "" };
    let posting = active.posting().get(room).map_or(Posting::Everyone, |rule| rule.posting);
    let writes = POSTING.iter().find(|(_, rule, _)| *rule == posting).map_or("", |(_, _, says)| says);
    let kept = active.kept_rooms().get(room).map(|days| format!(" {}", crewcraft_desktop_ui::server_keeping::room_words(*days))).unwrap_or_default();
    match active.room_details().get(room) {
        Some((name, topic)) if topic.is_empty() => println!("Name: {}. No topic.{archived}{writes}{kept}", printable(name)),
        Some((name, topic)) => println!("Name: {}. Topic: {}{archived}{writes}{kept}", printable(name), printable(topic)),
        None => eprintln!("You are not in {room}."),
    }
}

/// `rename <name>` and `topic [<text>]`: give the room another name or topic; `topic` alone removes it. `archive` and
/// `restore` (T509), and `posting` (T521).
fn describe_command(active: &mut LabSession, room: &str, what: Detail, text: &str) {
    match active.describe_room(room, what, text) {
        Ok(cursor) => println!("Done at {cursor}."),
        Err(error) => eprintln!("Room change failed ({error:?})."),
    }
}

fn role_word(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Guest => "guest",
        MemberRole::Member => "member",
        MemberRole::Admin => "admin",
        MemberRole::Owner => "owner",
    }
}

fn changes_sentence(active: &mut LabSession, room: &str, changes: Changes) -> &'static str {
    match changes {
        Changes::Fixed if active.list_rooms().is_ok() && active.channel_kind(room).is_some() => {
            "They are the people of the team, and are changed in its General channel."
        }
        Changes::Any => "Admins and owners can add, remove and change people.",
        Changes::RemovalOnly => "Nobody can be added here; people can leave or be removed.",
        Changes::Fixed => "Who is in this conversation cannot be changed.",
    }
}

/// `member <change> <email>`: add or remove someone (one's own address: leave), give them another role, or let them post
/// where only admins may (T540) and no longer. The role
/// the person has now is read first, because the server refuses a role change made against an old list.
fn member_command(active: &mut LabSession, room: &str, arguments: &str) {
    let change = arguments.split_once(' ').and_then(|(word, person)| {
        let change = match word {
            "add" => MemberChange::Add,
            "remove" => MemberChange::Remove,
            "member" => MemberChange::MakeMember,
            "admin" => MemberChange::MakeAdmin,
            "owner" => MemberChange::MakeOwner,
            "allow" => MemberChange::AllowPosts,
            "disallow" => MemberChange::StopPosts,
            _ => return None,
        };
        Some((change, person.trim()))
    });
    let Some((change, person)) = change else {
        eprintln!("Use member add|remove|member|admin|owner|allow|disallow <email>.");
        return;
    };
    let seen = match active.list_members(room) {
        Ok(members) => members.people.iter().find(|(member, _)| member == person).map_or(MemberRole::Member, |(_, role)| *role),
        Err(error) => {
            eprintln!("Members failed ({error:?}).");
            return;
        }
    };
    match active.change_member(room, person, change, seen) {
        Ok(cursor) => println!("Done at {cursor}."),
        Err(error) => eprintln!("Member change failed ({error:?})."),
    }
}
