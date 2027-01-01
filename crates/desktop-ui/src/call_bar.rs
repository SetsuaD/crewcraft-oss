//! The bar above everything while this app is in a call (task T451): the microphone can be muted from wherever the
//! person is in the window, and what is wrong with the call's sound is said there.
//!
//! Called by `lib.rs` with the app's `CallSound` updates and in every frame; the keys are in `go_to.rs`. Joining and
//! leaving stay in the room's header (`call_controls`).

use crewcraft_ui_model::{CallPicture, CallPicturesState, CallSoundState, Command, DeviceTrouble, SoundLink};
use egui::{Button, Label, RichText, Ui, vec2};

use crate::share::screen_problem;
use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, live_label};

/// What is wrong with the sound, a sentence each.
pub fn problems(sound: &CallSoundState) -> Vec<String> {
    let mut problems = Vec::new();
    match sound.link {
        SoundLink::Connecting => problems.push("Connecting the sound...".to_owned()),
        SoundLink::NotOffered => return vec!["This server's calls have no sound yet.".to_owned()],
        SoundLink::NotHere => return vec!["Calls have no sound in this app yet.".to_owned()],
        SoundLink::Connected => {}
    }
    for (device, trouble, so) in
        [("microphone", &sound.microphone, "the others cannot hear you"), ("speaker", &sound.speaker, "you cannot hear the others")]
    {
        problems.extend(trouble.as_ref().map(|trouble| device_problem(device, trouble, so)));
    }
    problems.extend(poor_connection(sound));
    problems
}

/// What a poor connection does to what is said, while it does (task T581). Nobody misses the words of somebody muted.
pub fn poor_connection(sound: &CallSoundState) -> Option<String> {
    let poor = sound.poor;
    let does = [
        (poor.said && !sound.muted, "the others do not hear all you say"),
        (poor.heard, "you do not hear all they say"),
        (poor.late, "what is said arrives late"),
    ];
    let does: Vec<&str> = does.into_iter().filter(|(is, _)| *is).map(|(_, does)| does).collect();
    let (last, others) = does.split_last()?;
    let list = if others.is_empty() { (*last).to_owned() } else { format!("{} and {last}", others.join(", ")) };
    Some(format!("The connection is poor: {list}."))
}

/// What is said when that is over.
pub const GOOD_AGAIN: &str = "The connection is good again.";

/// Why the others cannot see this person, though their camera is on.
pub fn camera_problem(pictures: &CallPicturesState) -> Option<String> {
    pictures.camera.as_ref().map(|trouble| device_problem("camera", trouble, "the others cannot see you"))
}

/// Why pictures that others show are not there: this connection is too slow for them.
pub fn no_room_problem(pictures: &CallPicturesState) -> Option<String> {
    let of = |(person, picture): &(String, CallPicture)| match picture {
        CallPicture::Camera => format!("the camera of {person}"),
        CallPicture::Screen => format!("the screen of {person}"),
    };
    let missing: Vec<String> = pictures.no_room.iter().map(of).collect();
    let (last, others) = missing.split_last()?;
    let (list, comes) = if others.is_empty() { (last.clone(), "It comes") } else { (format!("{} and {last}", others.join(", ")), "They come") };
    Some(format!("Your connection is too slow for {list}. {comes} back when there is room."))
}

/// What a phone, or a Mac about its camera, does before this app may use a device.
const PHONE_ASKS: &str = "The system asks you whether this app may use the";

fn device_problem(device: &str, trouble: &DeviceTrouble, so: &str) -> String {
    match trouble {
        DeviceTrouble::NoSoundSystem => format!("The sound of this device cannot be reached, so {so}."),
        DeviceTrouble::Missing => format!("There is no {device}, so {so}."),
        DeviceTrouble::Denied => format!("The system does not let this app use the {device}, so {so}. Its privacy settings can allow it."),
        DeviceTrouble::Asking => format!("{PHONE_ASKS} {device}. Until you allow it, {so}."),
        DeviceTrouble::Instead(name) => format!("{name} cannot be used now, so the system's {device} is used instead."),
        DeviceTrouble::Other(why) => format!("The {device} does not work ({why}), so {so}."),
    }
}

/// The width in which the call bar's buttons fit beside each other, with some of the text.
const ONE_ROW: f32 = 960.0;

impl Window {
    /// Whether the person is muted in the call this app is in; `None` with no call, or one without sound.
    pub fn call_muted(&self) -> Option<bool> {
        let sound = self.call_sound.as_ref().filter(|_| self.in_call.is_some())?;
        matches!(sound.link, SoundLink::Connecting | SoundLink::Connected).then_some(sound.muted)
    }

    pub(crate) fn call_sounds(&mut self, sound: CallSoundState) {
        if self.in_call.is_none() {
            return;
        }
        let before = self.call_muted();
        let good_again = sound.link == SoundLink::Connected && sound.poor == Default::default();
        let was_poor = self.call_sound.replace(sound).is_some_and(|sound| poor_connection(&sound).is_some());
        if was_poor && good_again {
            self.announce_of_call(GOOD_AGAIN.to_owned());
        }
        match (before, self.call_muted()) {
            (Some(false), Some(true)) => {
                let words = self.muted_words();
                self.announce_of_call(words);
            }
            (Some(true), Some(false)) => self.announce_of_call("Your microphone is on.".to_owned()),
            _ => {}
        }
    }

    /// Announce something that is true only while the call is.
    pub(crate) fn announce_of_call(&mut self, text: String) {
        self.call_said = Some(text.clone());
        self.announce(text);
    }

    /// The call is over, or another one: the status line keeps only what is not about it.
    pub(crate) fn forget_call_said(&mut self) {
        let said = self.call_said.take();
        if said.is_some() && self.announcement == said {
            self.announcement = None;
        }
    }

    pub(crate) fn toggle_mute(&mut self) {
        if let Some(muted) = self.call_muted()
            && (!muted || self.may_in_call(crewcraft_client_core::call_roles::SPEAK))
        {
            self.actions.push(Action::Room(Command::CallMute { on: !muted }));
        }
    }

    /// What `person` in the call this app is in is called: a guest by the name they gave (task T370k2).
    pub(crate) fn in_call_as<'a>(&'a self, person: &'a str) -> &'a str {
        let guests = self.in_call.as_ref().and_then(|(room, _)| self.call_guests.get(room));
        match guests.and_then(|guests| guests.get(person)) {
            Some(name) => name,
            None if crewcraft_proto::guest::is_guest(person) => "A guest",
            None => person,
        }
    }

    /// Where the call is, what the others get of this person, and who speaks.
    pub(crate) fn call_text(&self, room: &str) -> String {
        let mut text = format!("In a call in {}.", self.rooms.label(room));
        if self.call_muted() == Some(true) {
            text.push_str(" You are muted.");
        }
        if self.pictures.state.screen_on {
            text.push_str(" You are sharing your screen.");
        }
        let speaking = self.call_sound.as_ref().map(|sound| sound.speaking.iter().map(|who| self.in_call_as(who)).collect::<Vec<_>>().join(", "));
        let speaking = speaking.unwrap_or_default();
        if !speaking.is_empty() {
            text = format!("{text} Speaking: {speaking}");
        }
        text
    }

    fn mute_button(&mut self, ui: &mut Ui, height: f32) {
        if let Some(muted) = self.call_muted() {
            let text = if muted { "Unmute microphone" } else { "Mute microphone" };
            if ui.add(Button::new(text).min_size(vec2(0.0, height))).clicked() {
                self.toggle_mute();
            }
        }
    }

    /// The microphone, the camera and the screen. `apart` in the call's own window: the dialog that asks which screen
    /// is in the first window.
    pub(crate) fn device_buttons(&mut self, ui: &mut Ui, height: f32, apart: bool) {
        self.mute_button(ui, height);
        if let Some(on) = self.camera_on() {
            let text = if on { "Turn camera off" } else { "Turn camera on" };
            if ui.add(Button::new(text).min_size(vec2(0.0, height))).clicked() {
                self.toggle_camera();
            }
        }
        if let Some(away) = self.camera_looks_away() {
            let text = if away { "Use front camera" } else { "Use back camera" };
            if ui.add(Button::new(text).min_size(vec2(0.0, height))).clicked() {
                self.actions.push(Action::Room(Command::CallOtherCamera));
            }
        }
        if let Some(on) = self.screen_on() {
            let share = ui.add(Button::new(if on { "Stop sharing" } else { "Share screen" }).min_size(vec2(0.0, height)));
            if share.clicked() {
                self.toggle_screen((!apart).then_some(share.id));
            }
        }
    }

    /// What is wrong with the call, while something is.
    pub(crate) fn call_problems(&self, ui: &mut Ui) {
        let mut problems = self.call_sound.as_ref().map(problems).unwrap_or_default();
        problems.extend(camera_problem(&self.pictures.state));
        problems.extend(screen_problem(&self.pictures.state, &|who| self.in_call_as(who).to_owned()));
        problems.extend(no_room_problem(&self.pictures.state));
        let problems = problems.join(" ");
        if !problems.is_empty() {
            live_label(ui, "crewcraft-call-sound", RichText::new(problems).color(ui.visuals().warn_fg_color));
        }
    }

    pub(crate) fn call_bar(&mut self, ui: &mut Ui) {
        let Some((room, _)) = self.in_call.clone() else { return };
        let phone = ui.available_width() < PHONE_MAX_WIDTH;
        let height = if phone { TOUCH_TARGET } else { 0.0 };
        // Too narrow for all the buttons and the text in one row.
        let narrow = ui.available_width() < ONE_ROW;
        let text = self.call_text(&room);
        // What is in the call's own window is not here a second time, but for the microphone.
        let out = self.call_popped_out() == Some(true);
        // A scope of its own id: what shows above the bar comes and goes, and must not take the focus off its buttons.
        let scope = egui::UiBuilder::new().scope_id(egui::Id::unique("crewcraft-call-bar-buttons"));
        egui::Panel::top("crewcraft-call-bar").show(ui, |ui| {
            ui.scope_builder(scope, |ui| {
                let buttons = |ui: &mut Ui| {
                    if out {
                        self.mute_button(ui, height);
                    } else {
                        self.device_buttons(ui, height, false);
                        self.act_buttons(ui, height);
                        self.hold_button(ui, height, false);
                    }
                    if self.sound_offered() {
                        let text = if self.pictures.has_camera { "Devices" } else { "Sound" };
                        let sound = ui.add(Button::new(text).min_size(vec2(0.0, height)));
                        if sound.clicked() {
                            self.open_sound(Some(sound.id));
                        }
                    }
                    self.call_window_button(ui, height, false);
                    if self.room_shown() != Some(room.as_str()) && ui.add(Button::new("Go to the call").min_size(vec2(0.0, height))).clicked() {
                        self.go_to_room(&room);
                    }
                    if !narrow {
                        ui.add(Label::new(text.as_str()).truncate());
                    }
                };
                if narrow { ui.horizontal_wrapped(buttons) } else { ui.horizontal(buttons) }
            });
            if narrow {
                ui.add(Label::new(text.as_str()).truncate());
            }
            if !out {
                self.act_rows(ui, height);
                self.call_problems(ui);
            }
        });
    }
}
