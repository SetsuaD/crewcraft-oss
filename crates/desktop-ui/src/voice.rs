//! Voice messages (task T567): recording one for the message being written, and playing the ones people sent.
//!
//! Owns: the Record button of the message box, the row with the time, Stop and Discard while the microphone is on, and Play and
//! Stop at a sound file. The app records and plays ([`VoiceAsk`]), and says how it goes ([`VoiceNews`]). What was recorded is
//! attached to the message as any file is, so it can be heard and taken off again before it is sent.
//!
//! The microphone is on only while its row shows: another room or page, a call and signing out end the recording.

use crewcraft_proto::push::MAX_ATTACHMENTS;
use egui::{Button, Ui};

use crate::clock::Clock;
use crate::new_room::part;
use crate::{Action, FileChip, Return, Window, focus_if, small, text_width};

/// What the window asks of the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceAsk {
    /// Record a voice message for `room` until told to stop.
    Record { room: String },
    /// Stop recording, and keep what was said or forget it.
    Stop { keep: bool },
    /// Play this file instead of any other.
    Play { file: [u8; 16], size: u64 },
    /// Play nothing any more.
    Silence,
}

/// What the app says about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceNews {
    /// The microphone is on, for this long.
    Recording { seconds: u32 },
    /// It is off, and what was said is on its way to `room` as a file. `note`: what the person should know about it.
    Recorded { room: String, seconds: u32, note: Option<String> },
    /// Nothing was recorded, and why.
    NotRecorded(String),
    /// This many seconds of `length` were played.
    Playing { file: [u8; 16], at: u32, length: u32 },
    /// It was played to its end, or could not be.
    Played { file: [u8; 16], failed: Option<String> },
}

struct Recording {
    room: String,
    /// How long the microphone is on; `None` before it is.
    seconds: Option<u32>,
    /// The person stopped it.
    stopped: bool,
    /// Its row was drawn in this frame.
    drawn: bool,
    /// One of its buttons has the focus.
    focused: bool,
}

#[derive(Clone, Copy)]
struct Playing {
    file: [u8; 16],
    /// How many seconds of how many were played; `None` before it is heard.
    at: Option<(u32, u32)>,
}

/// What the rows of the conversation need to know.
#[derive(Clone, Copy, Default)]
pub(crate) struct Heard {
    offered: bool,
    playing: Option<Playing>,
}

#[derive(Default)]
pub(crate) struct Voice {
    pub(crate) heard: Heard,
    recording: Option<Recording>,
}

impl Heard {
    /// Play or Stop for `chip`, when it is something to listen to, and how far it is. Whether it was pressed.
    pub(crate) fn play_button(&self, ui: &mut Ui, chip: &FileChip) -> bool {
        if !self.offered || !playable(&chip.name, chip.size, chip.file) {
            return false;
        }
        let word = if self.playing.is_some_and(|playing| playing.file == chip.file) { "Stop" } else { "Play" };
        let button = ui.add(small(ui, word));
        ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("{word} {}", chip.name)));
        button.clicked()
    }

    /// The width that Play and the time take beside `chip`.
    pub(crate) fn width(&self, ui: &Ui, chip: &FileChip) -> f32 {
        let plays = self.offered && playable(&chip.name, chip.size, chip.file);
        if plays { text_width(ui, "Stop 0:00 of 0:00") + 30.0 } else { 0.0 }
    }

    /// How far the voice message in `chip` is, while it plays.
    pub(crate) fn at(&self, chip: &FileChip) -> Option<String> {
        let (at, length) = self.playing.filter(|playing| playing.file == chip.file)?.at?;
        Some(format!("{} of {}", clock_time(at.min(length)), clock_time(length)))
    }
}

impl Voice {
    /// The button that begins to record.
    pub(crate) fn button_ui(&self, ui: &mut Ui, focus_to: &mut Option<Return>) -> bool {
        if !self.heard.offered {
            return false;
        }
        // The rows above it come and go while a voice message is made, and must not take the focus off it.
        let button = part(ui, ("voice", "record"), |ui| ui.add_enabled(self.recording.is_none(), Button::new("Record")));
        ui.ctx().accesskit_node_builder(button.id, |node| node.set_label("Record a voice message"));
        if self.recording.is_none() {
            focus_if(focus_to, Return::Record, &button);
        }
        if button.gained_focus() {
            button.scroll_to_me(None);
        }
        button.clicked()
    }

    /// Whether the message for `room` waits for what is being said.
    pub(crate) fn records_for(&self, room: &str) -> bool {
        self.recording.as_ref().is_some_and(|recording| recording.room == room)
    }

    pub(crate) fn can_record(&self) -> bool {
        self.heard.offered && self.recording.is_none()
    }
}

impl Window {
    /// The app can record and play sound here.
    pub fn offer_voice(&mut self) {
        self.voice.heard.offered = true;
    }

    /// Whether the microphone is on for a voice message.
    pub fn recording(&self) -> bool {
        self.voice.recording.is_some()
    }

    fn ask_voice(&mut self, ask: VoiceAsk) {
        self.actions.push(Action::Voice(ask));
    }

    pub(crate) fn record(&mut self, room: &str) {
        if self.in_call.is_some() {
            self.notice = Some("Leave the call to record a voice message.".to_owned());
        } else if self.pending_files(room).len() + self.phone_files.adding_to(room) >= MAX_ATTACHMENTS {
            self.notice = Some(format!("A message takes at most {MAX_ATTACHMENTS} files."));
        } else {
            self.notice = None;
            self.voice.heard.playing = None;
            self.voice.recording = Some(Recording { room: room.to_owned(), seconds: None, stopped: false, drawn: true, focused: false });
            self.focus_to = Some(Return::StopRecording);
            self.unanswered.settled(room);
            self.ask_voice(VoiceAsk::Record { room: room.to_owned() });
        }
    }

    /// Play `chip`, or stop it when it plays.
    pub(crate) fn play(&mut self, chip: &FileChip) {
        if self.voice.heard.playing.is_some_and(|playing| playing.file == chip.file) {
            self.voice.heard.playing = None;
            self.ask_voice(VoiceAsk::Silence);
        } else if self.voice.recording.is_some() {
            self.notice = Some("Stop the recording first.".to_owned());
        } else {
            self.notice = None;
            self.voice.heard.playing = Some(Playing { file: chip.file, at: None });
            self.ask_voice(VoiceAsk::Play { file: chip.file, size: chip.size });
        }
    }

    /// The row that shows while the microphone is on, or is being opened.
    pub(crate) fn recording_ui(&mut self, ui: &mut Ui, room: &str) {
        let Some(recording) = self.voice.recording.as_mut().filter(|recording| recording.room == room) else { return };
        recording.drawn = true;
        let (seconds, stopped) = (recording.seconds, recording.stopped);
        let mut end = None;
        let row = |ui: &mut Ui| {
            let stop = ui.add_enabled(!stopped, Button::new("Stop"));
            ui.ctx().accesskit_node_builder(stop.id, |node| node.set_label("Stop recording and attach it"));
            focus_if(&mut self.focus_to, Return::StopRecording, &stop);
            let discard = ui.add_enabled(!stopped, Button::new("Discard"));
            ui.ctx().accesskit_node_builder(discard.id, |node| node.set_label("Discard the recording"));
            if stop.clicked() {
                end = Some(true);
            } else if discard.clicked() {
                end = Some(false);
            }
            ui.label(match seconds {
                Some(seconds) => format!("Recording {}", clock_time(seconds)),
                None => "Waiting for the microphone".to_owned(),
            });
            stop.has_focus() || discard.has_focus()
        };
        let focused = part(ui, ("voice", "row"), |ui| ui.horizontal_wrapped(row).inner);
        if let Some(recording) = &mut self.voice.recording {
            recording.focused = focused;
        }
        if let Some(keep) = end {
            self.stop_recording(keep);
            self.focus_beside();
        }
    }

    fn stop_recording(&mut self, keep: bool) {
        let Some(recording) = &mut self.voice.recording else { return };
        if std::mem::replace(&mut recording.stopped, true) {
            return;
        }
        if !keep {
            self.voice.recording = None;
            self.announce("The recording was discarded.".to_owned());
        }
        self.ask_voice(VoiceAsk::Stop { keep });
    }

    /// After a frame, and in place of one while the window is out of sight: a microphone nobody sees is on is switched off, and what was said is kept.
    pub(crate) fn watch_recording(&mut self) {
        let Some(recording) = &mut self.voice.recording else { return };
        if !std::mem::replace(&mut recording.drawn, false) || self.in_call.is_some() {
            self.stop_recording(true);
        }
    }

    pub(crate) fn voice_told(&mut self, news: VoiceNews) {
        match news {
            VoiceNews::Recording { seconds } => {
                let Some(recording) = &mut self.voice.recording else { return };
                if recording.seconds.replace(seconds).is_none() {
                    self.announce("Recording.".to_owned());
                }
            }
            VoiceNews::Recorded { room, seconds, note } => {
                self.recording_over();
                self.announce(format!("The voice message of {} is attached.", clock_time(seconds)));
                self.notice = note;
                self.phone_files.adding(room, 1);
            }
            VoiceNews::NotRecorded(why) => {
                self.recording_over();
                self.notice = Some(why);
            }
            VoiceNews::Playing { file, at, length } => {
                if let Some(playing) = self.voice.heard.playing.as_mut().filter(|playing| playing.file == file) {
                    playing.at = Some((at, length));
                }
            }
            VoiceNews::Played { file, failed } => {
                self.voice.heard.playing.take_if(|playing| playing.file == file);
                self.notice = failed.or(self.notice.take());
            }
        }
    }

    /// The row goes, and the focus stays with the message if one of its buttons had it.
    fn recording_over(&mut self) {
        if self.voice.recording.take().is_some_and(|recording| recording.focused && !recording.stopped) {
            self.focus_beside();
        }
    }

    /// To the message box, where Enter sends; on a phone that would raise the keyboard, so to Record there.
    pub(crate) fn focus_beside(&mut self) {
        self.focus_to = Some(if self.go_to.narrow { Return::Record } else { Return::Composer });
    }

    /// The person signed out: nothing is recorded or played any more.
    pub(crate) fn voice_over(&mut self) {
        if self.voice.recording.take().is_some() {
            self.ask_voice(VoiceAsk::Stop { keep: false });
        }
        if self.voice.heard.playing.take().is_some() {
            self.ask_voice(VoiceAsk::Silence);
        }
    }
}

/// Whether a file is a sound the app may be able to play: an Ogg Opus name, not too large to be kept in memory, and not one
/// an import could not capture.
pub fn playable(name: &str, size: u64, file: [u8; 16]) -> bool {
    let name = name.to_ascii_lowercase();
    let sound = [".ogg", ".oga", ".opus"].iter().any(|end| name.ends_with(end));
    sound && file != [0; 16] && (1..=crewcraft_ui_model::MAX_PREVIEW_BYTES).contains(&size)
}

/// `1:05`.
pub fn clock_time(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// `voice-message-2026-12-30-140705.ogg`, by the clock on the wall.
pub fn file_name(clock: Option<Clock>) -> String {
    match crate::pasted::wall_time(clock) {
        Some(time) => format!("voice-message-{time}.ogg"),
        None => "voice-message.ogg".to_owned(),
    }
}
