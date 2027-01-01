//! A call from the command line (task T454): `crewcraft lab call` signs in, joins the meeting that is named (T531), or else
//! starts the room's call or joins the one
//! there is, and reads `mute`, `unmute`, `camera on`, `camera off`, `screen on`, `screen off`, `hand up`, `react` and the rest of
//! `COMMANDS` until the call is over. The call itself is the worker's, the same as in the window. `main.rs` reads the lines and prints; here is everything between, so a test can drive it.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use crewcraft_client_core::call_acts::{CallAct, CallNow};
use crewcraft_client_core::call_groups::{MAX_GROUPS, MAX_MINUTES};
use crewcraft_client_core::call_roles::{self, EVERYTHING, SHARE, SHOW, SPEAK};
use crewcraft_desktop_ui::{GOOD_AGAIN, call_problems, camera_problem, dealt, groups_changed, no_room_problem, poor_connection, screen_problem};
use crewcraft_proto::push::{REACTIONS, reaction_name};
use crewcraft_ui_model::{
    CallPicture, CallPicturesState, CallSoundState, Command, RingOutcome, ScreenChoice, ScreenSource, ScreensOffered, SoundLink,
};

use crate::room_commands::printable;
use crate::signed_in::Credentials;
use crate::worker::{Event, Worker};

pub const COMMANDS: &str = "mute, unmute, hold, resume, ring PERSON, ring PERSON and leave, camera on, camera off, screen on, screen off, hand up, hand down [PERSON], react NAME, mute others, \
                            hands down, spotlight PERSON, spotlight off, only presenters [speak] [show] [share], everybody, present PERSON, \
                            present no more PERSON, groups NUMBER [for MINUTES], groups off, group NUMBER [PERSON], group off [PERSON], \
                            who, leave";
/// How often the typed lines are looked at.
const TURN: Duration = Duration::from_millis(50);
/// How long the server has to answer the leaving; the call is left on this side either way.
const LEAVING: Duration = Duration::from_secs(5);

/// Where the call is.
#[derive(Default)]
struct Now {
    /// The meeting to join, when it is not just the room's call.
    meeting: Option<u64>,
    /// The person whose command this is.
    me: String,
    call: Option<u64>,
    people: Vec<String>,
    /// What the guests in it are called, by who they are in the call (task T370k2).
    guests: BTreeMap<String, String>,
    /// Somebody else was in the call at some time.
    met: bool,
    sound: Option<CallSoundState>,
    pictures: CallPicturesState,
    /// What `screen on` listed, for the number after it.
    screens: Vec<ScreenSource>,
    leaving: Option<Instant>,
    /// The person put the call on hold.
    held: bool,
    /// The room the call goes on in, and whether it is going there.
    room: Option<String>,
    moves: bool,
    /// The person leaves once somebody they ring is in it.
    hands_over: bool,
    /// Raised hands and the like, once the server told of them.
    acts: Option<CallNow>,
}

impl Now {
    /// What `person` in the call is called.
    fn called(&self, person: &str) -> String {
        match self.guests.get(person) {
            Some(name) => printable(name),
            None if crewcraft_proto::guest::is_guest(person) => "A guest".to_owned(),
            None => printable(person),
        }
    }
}

/// Be in `room`'s call until the person leaves it (or `lines` ends), and tell what happens with `say`, a line each. The
/// error says why there was no call, or why it ended without them.
pub fn run(
    started: &(Worker, Receiver<Event>),
    credentials: Credentials,
    room: &str,
    lines: &Receiver<String>,
    say: &mut dyn FnMut(&str),
) -> Result<(), String> {
    join(started, credentials, room, None, lines, say)
}

/// As `run`, in the call of `meeting`, a number that `meetings` of the command-line chat shows. A meeting with guests is only
/// joined this way (docs/MEETINGS.md).
pub fn join(
    (worker, events): &(Worker, Receiver<Event>),
    credentials: Credentials,
    room: &str,
    meeting: Option<u64>,
    lines: &Receiver<String>,
    say: &mut dyn FnMut(&str),
) -> Result<(), String> {
    const STOPPED: &str = "The connection to the server has stopped.";
    if !worker.sign_in(credentials) {
        return Err(STOPPED.into());
    }
    let mut now = Now { meeting, ..Now::default() };
    loop {
        let at = now.room.clone();
        let room = at.as_deref().unwrap_or(room);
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
        "hold" => {
            worker.send(Command::CallHold { then: None });
        }
        line if line.starts_with("ring ") || line.starts_with("bring ") => {
            let (new_room, rest) = line.strip_prefix("bring ").map_or((false, line.trim_start_matches("ring ")), |rest| (true, rest));
            let (person, leave) = rest.strip_suffix(" and leave").map_or((rest, false), |person| (person, true));
            (now.moves, now.hands_over) = (new_room, leave);
            worker.send(Command::CallRing { person: person.trim().to_owned(), new_room, leave });
        }
        "resume" if now.held => {
            worker.send(Command::CallJoin { room: room.to_owned(), call });
        }
        "camera on" | "camera off" => {
            worker.send(Command::CallCamera { on: line == "camera on" });
        }
        "screen off" => {
            worker.send(Command::CallScreen { share: None });
        }
        "screen on" => match worker.screens() {
            Ok(ScreensOffered::SystemPicks) => {
                say("Choose what to share in the system's window.");
                worker.send(Command::CallScreen { share: Some(ScreenChoice::SystemPicks) });
            }
            Ok(ScreensOffered::Listed(screens)) => {
                for (at, screen) in screens.iter().enumerate() {
                    say(&format!("{}: {}{}", at + 1, if screen.window { "window " } else { "" }, printable(&screen.name)));
                }
                say(if screens.is_empty() { "There is nothing to share." } else { "Type screen on and the number of what everybody shall see." });
                now.screens = screens;
            }
            Err(trouble) => say(&screen_problem(&CallPicturesState { screen: Some(trouble), ..Default::default() }, &printable).unwrap_or_default()),
        },
        "leave" | "quit" => {
            now.leaving = Some(Instant::now());
            worker.send(Command::CallLeave { room: room.to_owned(), call });
        }
        "who" => {
            let speaking = now.sound.as_ref().map(|sound| sound.speaking.clone()).unwrap_or_default();
            let people = now.people.iter().chain(now.guests.keys()).map(|person| {
                let is = |shows| now.pictures.shown.contains(&(person.clone(), shows));
                let acts = now.acts.as_ref();
                let says = [
                    (speaking.contains(person), "speaking"),
                    (is(CallPicture::Camera), "camera on"),
                    (is(CallPicture::Screen), "sharing a screen"),
                    (acts.is_some_and(|acts| acts.hands.contains(person)), "hand up"),
                    (acts.is_some_and(|acts| acts.held.contains(person)), "on hold"),
                    (acts.is_some_and(|acts| acts.spotlight.as_ref() == Some(person)), "in the spotlight"),
                    (acts.and_then(|acts| acts.roles.as_ref()).is_some_and(|roles| roles.presenters.contains(person)), "presenter"),
                ];
                let group = acts.map(|acts| acts.group(person)).filter(|group| *group != 0).map(|group| format!("group {group}"));
                let says: Vec<_> = says.into_iter().filter(|(so, _)| *so).map(|(_, says)| says.to_owned()).chain(group).collect();
                now.called(person) + &if says.is_empty() { String::new() } else { format!(" ({})", says.join(", ")) }
            });
            say(&format!("In the call: {}.", people.collect::<Vec<_>>().join(", ")));
        }
        _ => {
            match act(line).or_else(|| groups(now, line)) {
                Some(Ok(act)) => {
                    worker.send(Command::CallAct { act });
                    return;
                }
                Some(Err(why)) => return say(&why),
                None => {}
            }
            let number = line.strip_prefix("screen on ").and_then(|number| number.trim().parse::<usize>().ok());
            match (number.and_then(|number| now.screens.get(number.checked_sub(1)?)), number) {
                (Some(screen), _) => {
                    worker.send(Command::CallScreen { share: Some(ScreenChoice::Listed(screen.id.clone())) });
                }
                (None, Some(_)) => say("There is no such number. Type screen on to see what there is."),
                (None, None) => say(&format!("Use {COMMANDS}.")),
            }
        }
    }
}

/// What `line` asks to do in the call besides speaking; `None` when it is something else, and why it cannot be.
pub(crate) fn act(line: &str) -> Option<Result<CallAct, String>> {
    let act = match line {
        "hand up" => CallAct::RaiseHand,
        "hand down" => CallAct::LowerHand,
        "hands down" => CallAct::LowerHands,
        "mute others" => CallAct::MuteOthers,
        "spotlight off" => CallAct::EndSpotlight,
        "everybody" => CallAct::OnlyPresenters(0),
        _ => {
            if let Some(parts) = line.strip_prefix("only presenters") {
                let parts = parts.split_whitespace().map(|part| match part {
                    "speak" => Some(SPEAK),
                    "show" => Some(SHOW),
                    "share" => Some(SHARE),
                    _ => None,
                });
                let only = parts.reduce(|all, part| Some(all? | part?)).unwrap_or(Some(EVERYTHING));
                return Some(
                    only.map(CallAct::OnlyPresenters).ok_or_else(|| "Use only presenters with speak, show or share, or with none for all.".into()),
                );
            }
            if let Some(person) = line.strip_prefix("present no more ") {
                return Some(Ok(CallAct::StopPresenting(person.trim().to_owned())));
            }
            if let Some(person) = line.strip_prefix("present ") {
                return Some(Ok(CallAct::Present(person.trim().to_owned())));
            }
            if let Some(name) = line.strip_prefix("react") {
                let code = REACTIONS.iter().zip(1..).find(|(known, _)| known.eq_ignore_ascii_case(name.trim())).map(|(_, code)| code);
                return Some(code.map(CallAct::React).ok_or_else(|| format!("Use react and one of {}.", REACTIONS.join(", "))));
            }
            if let Some(person) = line.strip_prefix("hand down ") {
                return Some(Ok(CallAct::LowerHandOf(person.trim().to_owned())));
            }
            let person = line.strip_prefix("spotlight ")?;
            CallAct::Spotlight(person.trim().to_owned())
        }
    };
    Some(Ok(act))
}

/// What `line` asks to do with the small groups of the call (task T652); `None` when it is about something else.
fn groups(now: &Now, line: &str) -> Option<Result<CallAct, String>> {
    const HOW: &str = "Use groups and how many, and if you like for and the minutes: groups 3 for 10.";
    let (what, rest) = line.split_once(' ')?;
    let words: Vec<&str> = rest.split_whitespace().collect();
    Some(match (what, &words[..]) {
        ("groups", ["off"]) => Ok(CallAct::Split { minutes: 0, places: Vec::new() }),
        ("groups", [count, time @ ..]) => {
            let minutes = match time {
                [] => Some(0),
                ["for", minutes] => minutes.parse().ok().filter(|minutes| (1..=MAX_MINUTES).contains(minutes)),
                _ => None,
            };
            let count = count.parse().ok().filter(|count| (1..=MAX_GROUPS).contains(count));
            let others: Vec<String> = now.people.iter().filter(|person| **person != now.me).chain(now.guests.keys()).cloned().collect();
            match (count, minutes) {
                (Some(_), Some(_)) if others.is_empty() => Err("Nobody else is in the call.".to_owned()),
                (Some(count), Some(minutes)) => Ok(CallAct::Split { minutes, places: dealt(&others, count) }),
                _ => Err(HOW.to_owned()),
            }
        }
        ("group", [group, person @ ..]) if person.len() < 2 => {
            let person = person.first().map_or_else(|| now.me.clone(), |person| (*person).to_owned());
            let group = if *group == "off" { Some(0) } else { group.parse().ok().filter(|group| (1..=MAX_GROUPS).contains(group)) };
            group.map(|group| CallAct::Place { person, group }).ok_or_else(|| "Use group and its number, or group off.".to_owned())
        }
        _ => return None,
    })
}

/// What `event` changes; the result once the call is over.
fn happened(worker: &Worker, now: &mut Now, room: &str, event: Event, say: &mut dyn FnMut(&str)) -> Option<Result<(), String>> {
    match event {
        Event::SignedIn { email, .. } if now.call.is_none() => {
            now.me = email;
            let room = room.to_owned();
            worker.send(match now.meeting {
                Some(meeting) => Command::JoinMeeting { room, meeting },
                None => Command::CallStart { room, video: false },
            });
        }
        Event::InCall { call, .. } if now.call.is_none() => {
            now.call = Some(call);
            say(&format!("You are in the call in {}. Commands: {COMMANDS}.", printable(room)));
        }
        Event::Calls { room: at, open: Some(open), .. } if at == room => {
            now.met |= open.participants.len() > 1;
            now.people = open.participants;
        }
        Event::CallGuests { room: at, guests } if at == room => {
            now.met |= !guests.is_empty();
            now.guests = guests;
        }
        Event::CallSound(sound) => sounds(now, sound, say),
        Event::CallPictures(pictures) => shows(now, pictures, say),
        Event::CallNow(acts) => acted(now, acts, say),
        Event::HeldCalls { calls, over } => {
            let was = std::mem::replace(&mut now.held, calls.iter().any(|(of, _)| of == room));
            if now.held && !was {
                now.sound = None;
                say("The call is on hold. Nobody hears you. Type resume to go on.");
            } else if over.is_some() && was {
                return Some(Err("The call is over for you.".to_owned()));
            }
        }
        Event::CallRing { person, outcome } => {
            now.moves = false;
            let person = printable(&person);
            match outcome {
                RingOutcome::Rings => say(&format!("Ringing {person}.")),
                RingOutcome::NoAnswer => say(&format!("{person} did not answer.")),
                RingOutcome::NotInRoom => {
                    say(&format!("{person} is not in this room. Type bring {person} to go on in a new room with everybody who is in the call."));
                }
                RingOutcome::GoesOnIn(room) => {
                    say(&format!("The call goes on in the new room {}. The others are rung.", printable(&room)));
                    now.room = Some(room);
                }
                RingOutcome::Not(why) => say(&why),
            }
        }
        Event::InCall { call, .. } if now.moves => now.call = Some(call),
        Event::InCall { .. } => say("You are in the call again."),
        Event::LeftCall { .. } if now.held || now.moves => {}
        Event::LeftCall { reason, .. } if now.call.is_some() => {
            if !now.met && reason.is_none() {
                say("Nobody else was in the call. In the chat, voice <seconds> leaves a voice message.");
            }
            return Some(match reason {
                Some(reason) if now.hands_over => {
                    say(&reason);
                    Ok(())
                }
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

/// Say what is new of the hands, reactions, muting and spotlight, and at first what is there already.
fn acted(now: &mut Now, acts: CallNow, say: &mut dyn FnMut(&str)) {
    let first = now.acts.is_none();
    let before = now.acts.replace(acts.clone()).unwrap_or_default();
    for person in acts.hands.iter().filter(|person| !before.hands.contains(person)) {
        say(&format!("{}: hand up.", printable(person)));
    }
    for person in before.hands.iter().filter(|person| !acts.hands.contains(person)) {
        say(&format!("{}: hand down.", printable(person)));
    }
    for person in acts.held.iter().filter(|person| !before.held.contains(person)) {
        say(&format!("{}: on hold.", printable(person)));
    }
    for person in before.held.iter().filter(|person| !acts.held.contains(person)) {
        say(&format!("{}: not on hold any more.", printable(person)));
    }
    let last = before.reactions.iter().map(|reaction| reaction.number).max().unwrap_or(0);
    for reaction in acts.reactions.iter().filter(|reaction| reaction.number > last) {
        say(&format!("{}: {}.", printable(&reaction.person), reaction_name(reaction.reaction).unwrap_or_default()));
    }
    if acts.muted_ms > before.muted_ms && !first {
        say(&format!("{} muted everybody else.", printable(&acts.muted_by)));
    }
    match &acts.spotlight {
        Some(person) if acts.spotlight != before.spotlight => say(&format!("{} is in the spotlight.", printable(person))),
        None if before.spotlight.is_some() => say("Nobody is in the spotlight any more."),
        _ => {}
    }
    if let Some(changed) = groups_changed(before.groups.as_ref(), acts.groups.as_ref(), &now.me, &|person| now.called(person)) {
        say(&changed);
    }
    let (roles, had) = (acts.roles.unwrap_or_default(), before.roles.unwrap_or_default());
    if roles.only != had.only {
        say(&match roles.only {
            0 => format!("Everybody may {}.", call_roles::in_words(EVERYTHING)),
            only => format!("Only presenters may {}.", call_roles::in_words(only)),
        });
    }
    for person in roles.presenters.iter().filter(|person| !had.presenters.contains(person)) {
        say(&format!("{} presents.", printable(person)));
    }
    for person in had.presenters.iter().filter(|person| !roles.presenters.contains(person)) {
        say(&format!("{} presents no more.", printable(person)));
    }
}

/// Say how the call sounds, only what is new of it. Who speaks changes all the time: `who` says that.
fn sounds(now: &mut Now, sound: CallSoundState, say: &mut dyn FnMut(&str)) {
    let before = now.sound.replace(sound.clone());
    let was_poor = before.as_ref().is_some_and(|before| poor_connection(before).is_some());
    let (was_muted, was) = before.map_or((false, Vec::new()), |before| (before.muted, state(&before)));
    let is = state(&sound);
    is.iter().filter(|line| !was.contains(line)).for_each(|line| say(line));
    if was_poor && sound.link == SoundLink::Connected && sound.poor == Default::default() {
        say(GOOD_AGAIN);
    }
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
    if is.screen_on != before.screen_on {
        say(if is.screen_on { "You are sharing your screen." } else { "Your screen is not shared any more." });
    }
    if let Some(problem) =
        screen_problem(is, &|who| now.called(who)).filter(|_| (&is.screen, &is.screen_waits) != (&before.screen, &before.screen_waits))
    {
        say(&problem);
    }
    if let Some(problem) = no_room_problem(is).filter(|_| is.no_room != before.no_room) {
        say(&problem);
    }
    if let Some(problem) = camera_problem(is).filter(|_| is.camera != before.camera) {
        say(&problem);
    }
    for (these, those, camera, screen) in
        [(is, &before, "turned the camera on", "shares a screen"), (&before, is, "no longer shows the camera", "no longer shares a screen")]
    {
        for (person, picture) in these.shown.iter().filter(|shown| !those.shown.contains(shown)) {
            let does = if *picture == CallPicture::Camera { camera } else { screen };
            say(&format!("{} {does}.", now.called(person)));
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
