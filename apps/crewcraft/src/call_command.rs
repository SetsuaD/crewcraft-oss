//! A call from the command line (task T454): `crewcraft lab call` signs in, starts the room's call or joins the one
//! there is, and reads `mute`, `unmute`, `camera on`, `camera off`, `who` and `leave` until the call is over. The call itself is the worker's, the
//! same as in the window. `main.rs` reads the lines and prints; here is everything between, so a test can drive it.

use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use crewcraft_desktop_ui::{call_problems, camera_problem};
use crewcraft_ui_model::{CallPicture, CallPicturesState, CallSoundState, Command, SoundLink};

use crate::room_commands::printable;
use crate::signed_in::Credentials;
use crate::worker::{Event, Worker};

pub const COMMANDS: &str = "mute, unmute, camera on, camera off, who, leave";
/// How often the typed lines are looked at.
const TURN: Duration = Duration::from_millis(50);
/// How long the server has to answer the leaving; the call is left on this side either way.
const LEAVING: Duration = Duration::from_secs(5);

/// Where the call is.
#[derive(Default)]
struct Now {
    call: Option<u64>,
    people: Vec<String>,
    sound: Option<CallSoundState>,
    pictures: CallPicturesState,
    leaving: Option<Instant>,
}

/// Be in `room`'s call until the person leaves it (or `lines` ends), and tell what happens with `say`, a line each. The
/// error says why there was no call, or why it ended without them.
pub fn run(
    (worker, events): &(Worker, Receiver<Event>),
    credentials: Credentials,
    room: &str,
    lines: &Receiver<String>,
    say: &mut dyn FnMut(&str),
) -> Result<(), String> {
    const STOPPED: &str = "The connection to the server has stopped.";
    if !worker.sign_in(credentials) {
        return Err(STOPPED.into());
    }
    let mut now = Now::default();
    loop {
        match events.recv_timeout(TURN) {
            Ok(event) => {
                if let Some(end) = happened(worker, &mut now, room, event, say) {
                    return end;
                }
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(STOPPED.into()),
        }
        if now.leaving.is_some_and(|since| since.elapsed() > LEAVING) {
            return Ok(());
        }
        // What is typed before the call is there waits for it.
        let Some(call) = now.call.filter(|_| now.leaving.is_none()) else { continue };
        match lines.try_recv() {
            Ok(line) => typed(worker, &mut now, room, call, line.trim(), say),
            Err(TryRecvError::Disconnected) => typed(worker, &mut now, room, call, "leave", say),
            Err(TryRecvError::Empty) => {}
        }
    }
}

fn typed(worker: &Worker, now: &mut Now, room: &str, call: u64, line: &str, say: &mut dyn FnMut(&str)) {
    match line {
        "" => {}
        "mute" | "unmute" => {
            worker.send(Command::CallMute { on: line == "mute" });
        }
        "camera on" | "camera off" => {
            worker.send(Command::CallCamera { on: line == "camera on" });
        }
        "leave" | "quit" => {
            now.leaving = Some(Instant::now());
            worker.send(Command::CallLeave { room: room.to_owned(), call });
        }
        "who" => {
            let speaking = now.sound.as_ref().map(|sound| sound.speaking.clone()).unwrap_or_default();
            let people = now.people.iter().map(|person| {
                let is = |shows| now.pictures.shown.contains(&(person.clone(), shows));
                let says =
                    [(speaking.contains(person), "speaking"), (is(CallPicture::Camera), "camera on"), (is(CallPicture::Screen), "sharing a screen")];
                let says: Vec<_> = says.into_iter().filter_map(|(so, says)| so.then_some(says)).collect();
                printable(person) + &if says.is_empty() { String::new() } else { format!(" ({})", says.join(", ")) }
            });
            say(&format!("In the call: {}.", people.collect::<Vec<_>>().join(", ")));
        }
        _ => say(&format!("Use {COMMANDS}.")),
    }
}

/// What `event` changes; the result once the call is over.
fn happened(worker: &Worker, now: &mut Now, room: &str, event: Event, say: &mut dyn FnMut(&str)) -> Option<Result<(), String>> {
    match event {
        Event::SignedIn { .. } if now.call.is_none() => {
            worker.send(Command::CallStart { room: room.to_owned(), video: false });
        }
        Event::InCall { call, .. } if now.call.is_none() => {
            now.call = Some(call);
            say(&format!("You are in the call in {}. Commands: {COMMANDS}.", printable(room)));
        }
        Event::Calls { room: at, open: Some(open), .. } if at == room => now.people = open.participants,
        Event::CallSound(sound) => sounds(now, sound, say),
        Event::CallPictures(pictures) => shows(now, pictures, say),
        Event::LeftCall { reason, .. } if now.call.is_some() => {
            return Some(match reason {
                Some(reason) if now.leaving.is_none() => Err(reason),
                _ => Ok(()),
            });
        }
        Event::Failed(problem) if now.call.is_none() => return Some(Err(problem.to_string())),
        Event::Failed(problem) => say(&problem.to_string()),
        Event::SessionEnded => return Some(Err("The server ended this sign-in. Run the command again.".into())),
        _ => {}
    }
    None
}

/// Say how the call sounds, only what is new of it. Who speaks changes all the time: `who` says that.
fn sounds(now: &mut Now, sound: CallSoundState, say: &mut dyn FnMut(&str)) {
    let before = now.sound.replace(sound.clone());
    let (was_muted, was) = before.map_or((false, Vec::new()), |before| (before.muted, state(&before)));
    let is = state(&sound);
    is.iter().filter(|line| !was.contains(line)).for_each(|line| say(line));
    if sound.muted != was_muted {
        say(if sound.muted { "Your microphone is muted." } else { "Your microphone is on." });
    }
}

/// Say what is new of the pictures.
fn shows(now: &mut Now, pictures: CallPicturesState, say: &mut dyn FnMut(&str)) {
    let before = std::mem::replace(&mut now.pictures, pictures);
    let is = &now.pictures;
    if is.camera_on != before.camera_on {
        say(if is.camera_on { "Your camera is on." } else { "Your camera is off." });
    }
    if let Some(problem) = camera_problem(is).filter(|_| is.camera != before.camera) {
        say(&problem);
    }
    for (these, those, camera, screen) in
        [(is, &before, "turned the camera on", "shares a screen"), (&before, is, "no longer shows the camera", "no longer shares a screen")]
    {
        for (person, picture) in these.shown.iter().filter(|shown| !those.shown.contains(shown)) {
            let does = if *picture == CallPicture::Camera { camera } else { screen };
            say(&format!("{} {does}.", printable(person)));
        }
    }
}

fn state(sound: &CallSoundState) -> Vec<String> {
    let mut lines = call_problems(sound);
    if sound.link == SoundLink::Connected {
        lines.insert(0, "The sound is connected.".to_owned());
    }
    lines
}
