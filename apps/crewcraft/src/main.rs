//! CrewCraft client executable: with no arguments it opens the desktop window (`app`, task T309); `--version` and the
//! loopback `lab chat` terminal client stay for development. On iOS the same window opens through `crewcraft::ios`
//! (task T421). `service enroll` enrolls this host as a device of a service account (task T620d), `service check`
//! asks the server whether it still admits it (task T620e), `service post` posts a message as it (task T620f), and
//! `service notify` posts one in a person's own room (task T621).

// A release build on Windows is a GUI program: no console window opens behind it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead, Cursor, IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use crewcraft::bootstrap_transport::BootstrapEndpoint;
use crewcraft::enroll_client::{FirstTotpCode, TotpSetup};
use crewcraft::lab_device::{LabDevice, LabDeviceKey};
use crewcraft_client_core::room_view::Shown;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::message::MAX_BODY;
use crewcraft_proto::signin::{MAX_EMAIL_BYTES, MAX_PASSWORD_BYTES};
use zeroize::Zeroizing;

const MAX_ROOT_DER: u64 = 16 * 1024;
/// Entries the lab command accepts at the confirmation prompt before it gives up.
const CONFIRM_ATTEMPTS: u32 = 3;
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
        [] => window()?,
        #[cfg(target_os = "ios")]
        [flag] if flag == crewcraft::ios::FOCUS_FIRST_FIELD => {
            version();
            crewcraft::ios::run(true)?;
        }
        [flag] if flag == "--version" => version(),
        [lab, chat, address, root_path, fingerprint, email, room] if lab == "lab" && chat == "chat" => {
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
            let endpoint = BootstrapEndpoint::new(address, "localhost", pin, &root_der).map_err(lab_error)?;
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
            chat_loop(&device, email, room)?;
        }
        [service, enroll, invitation, store, name] if service == "service" && enroll == "enroll" => {
            service_enroll(Path::new(invitation), Path::new(store), text_arg(name)?)?
        }
        [service, check, store] if service == "service" && check == "check" => {
            let subject = crewcraft::service_cli::check(Path::new(store), SERVICE_ENROLL_TIMEOUT).map_err(io::Error::other)?;
            println!("The server answered: it admits this host as {subject}.");
        }
        [service, post, store, room, key] if service == "service" && post == "post" => {
            let (room, key) = (text_arg(room)?, text_arg(key)?);
            service_post(|text| crewcraft::service_cli::post(Path::new(store), room, key, text, SERVICE_ENROLL_TIMEOUT))?
        }
        [service, notify, store, person, room_name, key] if service == "service" && notify == "notify" => {
            let (person, room_name, key) = (text_arg(person)?, text_arg(room_name)?, text_arg(key)?);
            service_post(|text| crewcraft::service_cli::notify(Path::new(store), person, room_name, key, text, SERVICE_ENROLL_TIMEOUT))?
        }
        _ => {
            eprintln!("crewcraft service enroll <invitation-file> <new-store-folder> <device-name>");
            eprintln!("    Enroll this host as a device of a service account, with the invitation file the server's owner made");
            eprintln!("    (crewcraft-server service). Use - to read the invitation from standard input.");
            eprintln!("crewcraft service check <store-folder>");
            eprintln!("    Connect as the service enrolled in that folder and wait for the server's answer. It answers only while");
            eprintln!("    it admits this host; the command fails once the device is revoked or the service removed.");
            eprintln!("crewcraft service post <store-folder> <room> <key>");
            eprintln!("    Post the text on standard input in a room the service is in, once for the key: 1 to 64 printable");
            eprintln!("    characters of your choosing, with no space. Running it again with the same key and text posts nothing");
            eprintln!("    new. Prints the message's number and \"posted\" or \"found\", or \"refused\" and the refusal's code.");
            eprintln!("crewcraft service notify <store-folder> <email> <room-name> <key>");
            eprintln!("    Post the text on standard input for one person, in a room of their own with that name, once for the");
            eprintln!("    key. The server makes the room the first time. Prints what service post prints.");
            eprintln!("crewcraft lab chat <loopback-address> <root.der> <root-sha256> <email> <room>");
            return Err(invalid("unknown command"));
        }
    }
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

/// `service post` (task T620f) and `service notify` (task T621), which `send` tells apart. The text comes from standard
/// input, so it can be long and is in no command line. The line ends at its end are not part of the message. A refusal
/// prints its code too, for a program that runs the command and must tell one from another.
fn service_post(send: impl FnOnce(&str) -> Result<crewcraft::service_cli::Posted, crewcraft::service_cli::ServiceError>) -> io::Result<()> {
    let text = crewcraft::service_cli::read_text(&mut io::stdin().lock()).map_err(io::Error::other)?;
    let posted = send(&text).map_err(|error| {
        if let crewcraft::service_cli::ServiceError::NotPosted(code) = error {
            println!("refused {code}");
        }
        io::Error::other(error)
    })?;
    println!("{} {}", posted.cursor, if posted.found { "found" } else { "posted" });
    Ok(())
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
fn window() -> io::Result<()> {
    version();
    crewcraft::ios::run(false)
}

#[cfg(not(target_os = "ios"))]
fn window() -> io::Result<()> {
    // wgpu first: on Windows it uses Direct3D 12, which falls back to the WARP software renderer when there is no GPU
    // driver (VMs, remote desktops), where only OpenGL 1.1 exists. OpenGL (glow) is the fallback if wgpu cannot start.
    match open_window(eframe::Renderer::Wgpu) {
        Ok(()) => Ok(()),
        Err(first) => open_window(eframe::Renderer::Glow).map_err(|second| io::Error::other(format!("{first}; then {second}"))),
    }
}

#[cfg(not(target_os = "ios"))]
fn open_window(renderer: eframe::Renderer) -> io::Result<()> {
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("CrewCraft")
        .with_app_id("crewcraft")
        .with_inner_size([960.0, 640.0])
        .with_min_inner_size([520.0, 360.0]);
    if let Some(icon) = icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, renderer, ..Default::default() };
    let join = crewcraft::app::join_from_link(crewcraft::app::JOIN_TIMEOUT);
    eframe::run_native("CrewCraft", options, Box::new(move |creation| Ok(Box::new(crewcraft::app::DesktopApp::new(&creation.egui_ctx, join)))))
        .map_err(|error| io::Error::other(format!("{renderer:?}: {error}")))
}

fn version() {
    let (major, minor) = crewcraft_client_core::PROTOCOL_VERSION;
    // The release version `cargo xtask` stamps the build with, or the workspace's 0.0.0 for an unstamped build.
    println!("crewcraft {} (protocol {major}.{minor})", option_env!("CREWCRAFT_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")));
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

fn chat_loop(device: &LabDevice<'_>, email: &str, room: &str) -> io::Result<()> {
    let mut session = None;
    println!("Type signin to connect.");
    loop {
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
                    println!("Commands: post <message>, edit <cursor> <message>, delete <cursor>, sync, quit.");
                }
                Err(error) => eprintln!("Sign-in failed ({error:?}). Try a fresh code."),
            }
        } else if let Some(active) = &mut session {
            if let Some(message) = command.strip_prefix("post ") {
                match active.post(room, message) {
                    Ok(cursor) => println!("Sent at {cursor}."),
                    Err(error) => eprintln!("Post failed ({error:?})."),
                }
            } else if let Some(arguments) = command.strip_prefix("edit ") {
                if let Some((cursor, message)) = arguments.split_once(' ')
                    && let Ok(target @ 1..) = cursor.parse::<u64>()
                {
                    match active.edit(room, target, message) {
                        Ok(cursor) => println!("Edited {target} at {cursor}."),
                        Err(error) => eprintln!("Edit failed ({error:?})."),
                    }
                } else {
                    eprintln!("Use edit <cursor> <message>.");
                }
            } else if let Some(cursor) = command.strip_prefix("delete ") {
                if let Ok(target @ 1..) = cursor.parse::<u64>() {
                    match active.delete(room, target) {
                        Ok(cursor) => println!("Deleted {target} at {cursor}."),
                        Err(error) => eprintln!("Delete failed ({error:?})."),
                    }
                } else {
                    eprintln!("Use delete <cursor>.");
                }
            } else if command == "sync" {
                match active.sync(room) {
                    Ok((head, lines)) => {
                        for entry in lines {
                            if let Shown::Line(line) = entry {
                                println!("{} {} {}", line.cursor, printable(&line.author), printable(&line.html));
                            }
                        }
                        println!("History through {head}.");
                    }
                    Err(error) => eprintln!("Sync failed ({error:?})."),
                }
            } else {
                println!("Commands: post <message>, edit <cursor> <message>, delete <cursor>, sync, signin, quit.");
            }
        } else {
            println!("Type signin to connect.");
        }
    }
}

fn printable(text: &str) -> String {
    text.chars().filter(|character| !character.is_control()).collect()
}
