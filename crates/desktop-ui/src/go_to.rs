//! Getting about without the mouse (T445): the keys for what the window can do, the box that goes to a room, a person or
//! a command by its name, and the list of the keys. `Do` names each command once; the keys, the box and the list all read
//! it from here, and `run` does it the way its button does.

use egui::{Align2, Button, Context, Event, Grid, Id, InputState, Key, KeyboardShortcut, Modifiers, RichText, ScrollArea, Ui, vec2};

use crewcraft_client_core::room_view::RoomSetting;
use crewcraft_client_core::rules::Doing;
use crewcraft_proto::activity::ActivityFilter;
use crewcraft_ui_model::Command;

use super::colors::Sizing;
use super::new_room::Making;
use super::room_list::{Group, Listed, Show};
use super::{Action, PhonePane, Return, Window, app_bar_button, format_bar, live_label, phone_layout, room_label};

/// The most rooms the box lists; what is typed narrows them down.
const MOST_ROOMS: usize = 8;

/// Below this width the list of the keys has what a key does under it, not beside it.
const TWO_COLUMNS: f32 = 440.0;

/// Something the window can do by a key or by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Do {
    Find,
    Keys,
    Activity,
    Chat,
    Calendar,
    Files,
    Saved,
    Calls,
    Search,
    Direct,
    NewRoom,
    NewTeam,
    NewChannel,
    PreviousRoom,
    NextRoom,
    NextUnread,
    NextPart,
    Attach,
    Format,
    Members,
    Library,
    Read,
    Unread,
    Set(RoomSetting, bool),
    List(Show),
    Sections,
    Call {
        video: bool,
    },
    Answer,
    JoinCall,
    MoveCall,
    LeaveCall,
    Hold,
    Resume,
    RingIn,
    Groups,
    LeaveGroup,
    Mute,
    Camera,
    Hand,
    CallWindow,
    MuteOthers,
    Presenters,
    Share,
    StopSharing,
    Sound,
    Tone,
    Sounds,
    /// The same dialog, where the app has a camera too.
    Devices,
    Pause,
    EndPause,
    Quiet,
    Colors,
    Size(Sizing),
    About,
    Feedback,
    OwnDevices,
    Reports,
    Administration,
    ServerRooms,
    ServerLook,
    ServerRules,
    ServerGroups,
    LookInto,
    Waiting,
    Poll,
    Stickers,
    EditTabs,
    Emoji,
    Record,
    Status,
    Away,
    WorkHours,
    People,
    OwnCard,
    OpenSaved,
    ShowSaved,
    SignOut,
}

const COMMAND_SHIFT: Modifiers = Modifiers::COMMAND.plus(Modifiers::SHIFT);
const ALT_SHIFT: Modifiers = Modifiers::ALT.plus(Modifiers::SHIFT);

/// The keys, in the order the list shows them.
const KEYS: [(Modifiers, Key, Do); 24] = [
    (Modifiers::COMMAND, Key::K, Do::Find),
    (Modifiers::NONE, Key::F1, Do::Keys),
    (Modifiers::COMMAND, Key::Num1, Do::Activity),
    (Modifiers::COMMAND, Key::Num2, Do::Chat),
    (Modifiers::COMMAND, Key::Num3, Do::Calendar),
    (Modifiers::COMMAND, Key::Num4, Do::Files),
    (Modifiers::COMMAND, Key::Num5, Do::Saved),
    (Modifiers::COMMAND, Key::Num6, Do::Calls),
    (Modifiers::COMMAND, Key::F, Do::Search),
    (Modifiers::COMMAND, Key::N, Do::Direct),
    (COMMAND_SHIFT, Key::N, Do::NewRoom),
    (Modifiers::ALT, Key::ArrowUp, Do::PreviousRoom),
    (Modifiers::ALT, Key::ArrowDown, Do::NextRoom),
    (ALT_SHIFT, Key::ArrowDown, Do::NextUnread),
    (Modifiers::NONE, Key::F6, Do::NextPart),
    (Modifiers::COMMAND, Key::O, Do::Attach),
    (COMMAND_SHIFT, Key::M, Do::Members),
    (Modifiers::COMMAND, Key::D, Do::Mute),
    (COMMAND_SHIFT, Key::D, Do::Camera),
    (COMMAND_SHIFT, Key::H, Do::Hand),
    (COMMAND_SHIFT, Key::O, Do::CallWindow),
    // `size_keys` takes these, with others that come to the same.
    (Modifiers::COMMAND, Key::Plus, Do::Size(Sizing::Larger)),
    (Modifiers::COMMAND, Key::Minus, Do::Size(Sizing::Smaller)),
    (Modifiers::COMMAND, Key::Num0, Do::Size(Sizing::Usual)),
];

/// Those that count in the call's own window too.
const CALL_KEYS: [Do; 4] = [Do::Mute, Do::Camera, Do::Hand, Do::CallWindow];

/// Keys that belong to the control they are pressed in, which the list names too.
const OTHER_KEYS: [(&str, &str); 4] = [
    ("Enter", "Send the message"),
    ("Shift+Enter", "Start a new line in the message"),
    ("Esc", "Close what opened last"),
    ("Tab, Shift+Tab", "Go to the next or the previous control"),
];

impl Do {
    fn label(self) -> &'static str {
        match self {
            Self::Find => "Go to a room, a person or a command",
            Self::Keys => "Show the keyboard shortcuts",
            Self::Activity => "Open Activity",
            Self::Chat => "Open the chat",
            Self::Calendar => "Open the calendar",
            Self::Files => "Open Files",
            Self::Saved => "Open Saved messages",
            Self::Calls => "Open Calls",
            Self::Search => "Search messages",
            Self::Direct => "Write a direct message",
            Self::NewRoom => "Make a new room",
            Self::NewTeam => "Make a new team",
            Self::NewChannel => "Add a channel to this team",
            Self::PreviousRoom => "Go to the previous room",
            Self::NextRoom => "Go to the next room",
            Self::NextUnread => "Go to the next unread room",
            Self::NextPart => "Go to the next part of the window",
            Self::Attach => "Attach a file",
            Self::Format => "Show or hide the buttons that format a message",
            Self::Members => "Show or hide the members of this room",
            Self::Library => "Open the library of this room",
            Self::Read => "Mark this room as read",
            Self::Unread => "Mark this room as unread",
            Self::Set(RoomSetting::Pinned, true) => "Pin this room to the top",
            Self::Set(RoomSetting::Pinned, false) => "Unpin this room from the top",
            Self::Set(RoomSetting::Hidden, true) => "Hide this room from the list",
            Self::Set(RoomSetting::Hidden, false) => "Show this room in the list",
            Self::Set(RoomSetting::Muted, true) => "Mute this room",
            Self::Set(RoomSetting::Muted, false) => "Unmute this room",
            Self::Set(RoomSetting::MentionsOnly, true) => "Notify me only of mentions in this room",
            Self::Set(RoomSetting::MentionsOnly, false) => "Notify me of all messages in this room",
            Self::List(Show::All) => "List all rooms",
            Self::List(Show::Unread) => "List only unread rooms",
            Self::List(Show::Direct) => "List only direct messages",
            Self::List(Show::Rooms) => "List only rooms, no direct messages",
            Self::Sections => "Change the sections of the room list",
            Self::Call { video: false } => "Start a call in this room",
            Self::Call { video: true } => "Start a video call in this room",
            Self::Answer => "Answer the call that rings",
            Self::JoinCall => "Join the call in this room",
            Self::MoveCall => "Move the call in this room to this device",
            Self::LeaveCall => "Leave the call",
            Self::Hold => "Put the call on hold",
            Self::RingIn => "Add somebody to the call, or hand it over",
            Self::Groups => "Split the call into small groups, or bring everybody back",
            Self::LeaveGroup => "Leave your small group in the call",
            Self::Resume => "Resume the call on hold",
            Self::Mute => "Mute or unmute your microphone in the call",
            Self::Camera => "Turn your camera on or off in the call",
            Self::Hand => "Raise your hand in the call, or lower it",
            Self::CallWindow => "Pop out the call into its own window, or bring it back",
            Self::MuteOthers => "Mute everybody else in the call",
            Self::Presenters => "Choose who presents in the call, and who may speak",
            Self::Share => "Share your screen with the call",
            Self::StopSharing => "Stop sharing your screen",
            Self::Sound => "Choose the microphone and speaker for calls",
            Self::Tone => "Turn the tone for calls on or off",
            Self::Sounds => "Mute sounds, or turn them on again",
            Self::Devices => "Choose the microphone, speaker and camera for calls",
            Self::Pause => "Pause notifications for 1 hour",
            Self::EndPause => "End the pause of notifications",
            Self::Quiet => "Change the quiet hours",
            Self::Colors => "Choose light or dark colors, a theme, or the text size",
            Self::Size(Sizing::Larger) => "Make text and buttons larger",
            Self::Size(Sizing::Smaller) => "Make text and buttons smaller",
            Self::Size(Sizing::Usual) => "Give text and buttons their usual size",
            Self::Feedback => "Send feedback about CrewCraft",
            Self::About => "Show the version and the open-source licenses",
            Self::OwnDevices => "Show your devices, to sign one out or remove it",
            Self::Status => "Set your status",
            Self::Away => "Say when you are out of office",
            Self::WorkHours => "Set your working hours",
            Self::People => "Find people and see their cards",
            Self::OwnCard => "Show your card",
            Self::OpenSaved => "Open the file you saved last",
            Self::ShowSaved => "Show the file you saved last in its folder",
            Self::Poll => "Ask a poll",
            Self::Stickers => "Put a sticker on the message",
            Self::EditTabs => "Add or change a tab of this room",
            Self::Emoji => "Put an emoji in the message",
            Self::Record => "Record a voice message",
            Self::Waiting => "Show your messages waiting to be sent",
            Self::Reports => "Show the messages people reported",
            Self::Administration => "Look after the people of this server",
            Self::ServerRooms => "Look after the rooms of this server",
            Self::ServerLook => "Set the look of the app for everybody",
            Self::ServerRules => "Say what people may do on this server",
            Self::ServerGroups => "Change the groups of people on this server",
            Self::LookInto => "Look into any room as a moderator",
            Self::SignOut => "Sign out",
        }
    }

    /// Its keys as this computer writes them; empty when it has none.
    fn keys(self, ctx: &Context) -> String {
        let of = KEYS.into_iter().find(|(.., what)| *what == self);
        of.map(|(modifiers, key, _)| ctx.format_shortcut(&KeyboardShortcut::new(modifiers, key))).unwrap_or_default()
    }
}

/// What the person can choose in the box.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Choice {
    Room(String),
    /// Find this person, to write to them.
    Person(String),
    Do(Do),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialog {
    Find,
    Keys,
}

#[derive(Default)]
pub(crate) struct GoTo {
    open: Option<Dialog>,
    typed: String,
    /// The dialog just opened: focus goes into it.
    focus_first: bool,
    /// What had focus before the dialog, and what gets it back in the next frame.
    before: Option<Id>,
    give_back: Option<Id>,
    /// The message box had focus when it was last drawn.
    pub(crate) in_composer: bool,
    /// Where the thread or the Members pane is, while one is beside the conversation.
    pub(crate) beside: Option<egui::Rect>,
    /// The window has the phone's layout.
    pub(crate) narrow: bool,
}

impl GoTo {
    /// What has the keyboard is in the pane beside the conversation.
    fn in_beside(&self, ctx: &Context) -> bool {
        let focused = ctx.memory(|memory| memory.focused()).and_then(|id| ctx.read_response(id));
        let within = |control: egui::Response| {
            // Not what lies over the window, such as the box for commands.
            control.layer_id.order == egui::Order::Background && self.beside.is_some_and(|pane| pane.contains(control.rect.center()))
        };
        focused.is_some_and(within)
    }
}

/// How well `label` fits what was typed, best first; `None` when a typed word is not in it.
fn fit(label: &str, typed: &str) -> Option<u8> {
    let (label, typed) = (label.to_lowercase(), typed.trim().to_lowercase());
    if !typed.split_whitespace().all(|word| label.contains(word)) {
        return None;
    }
    let begins = |word: &str| label.split(|c: char| !c.is_alphanumeric()).any(|part| part.starts_with(word));
    Some(if label.starts_with(&typed) {
        0
    } else if typed.split_whitespace().all(begins) {
        1
    } else {
        2
    })
}

/// Whether exactly these keys were pressed. They are taken, so that no box acts on them as well. Exactly: on many
/// keyboards AltGr, which is Ctrl with Alt, writes letters with the keys used here.
pub(crate) fn take(input: &mut InputState, modifiers: Modifiers, wanted: Key) -> bool {
    let before = input.events.len();
    input
        .events
        .retain(|event| !matches!(event, Event::Key { key, pressed: true, modifiers: held, .. } if *key == wanted && held.matches_exact(modifiers)));
    input.events.len() < before
}

impl Window {
    /// The room whose conversation is on the screen.
    pub(crate) fn room_shown(&self) -> Option<&str> {
        self.rooms.selected().filter(|_| self.conversation_drawn)
    }

    /// What can be done now, in the order the box lists it.
    fn can_do(&self) -> Vec<Do> {
        let wide = !self.go_to.narrow;
        let mut can = Vec::new();
        can.extend(self.rings().then_some(Do::Answer));
        can.extend([Do::Activity, Do::Chat, Do::Calendar]);
        if wide {
            can.extend([Do::Files, Do::Saved, Do::Search]);
        } else {
            can.push(Do::Saved);
            can.extend(self.files_page.offered.then_some(Do::Files));
            can.extend(self.find.offered.then_some(Do::Search));
        }
        can.extend(self.calls_page.offered.then_some(Do::Calls));
        if self.direct.offered() {
            can.push(Do::Direct);
        }
        let makes = self.may(Doing::CreateRooms);
        if self.new_room.offered && makes {
            can.push(Do::NewRoom);
        }
        can.extend((self.teams.offered && makes).then_some(Do::NewTeam));
        can.extend(self.room_shown().and_then(|room| self.teams.of(room)).filter(|team| self.takes_channels(team)).map(|_| Do::NewChannel));
        can.extend([Do::PreviousRoom, Do::NextRoom, Do::NextUnread]);
        can.extend(Show::ALL.into_iter().filter(|show| *show != self.show_rooms).map(Do::List));
        if self.sections.offered {
            can.push(Do::Sections);
        }
        if self.area_open() || self.find.open {
            can.extend((!self.go_to.narrow).then_some(Do::NextPart));
        }
        if let Some(room) = self.room_shown() {
            let settings = self.rooms.settings(room);
            let writes = self.has_message_box(room);
            let sends = writes && self.editing.is_none() && self.may(Doing::SendFiles);
            can.push(Do::NextPart);
            if sends && !self.phone_files.offered {
                can.push(Do::Attach);
            }
            if sends && self.voice.can_record() {
                can.push(Do::Record);
            }
            if writes {
                can.push(Do::Format);
            }
            if self.members.offered {
                can.push(Do::Members);
            }
            if self.library.offered && !self.library_shows(room) {
                can.push(Do::Library);
            }
            can.extend([Do::Read, Do::Unread]);
            can.extend([RoomSetting::Pinned, RoomSetting::Hidden].map(|setting| Do::Set(setting, !settings.get(setting))));
            if self.mentions_only_offered && !self.room_labels.contains_key(room) {
                if settings.muted || settings.mentions_only {
                    can.push(Do::Set(RoomSetting::MentionsOnly, false));
                }
                if settings.muted || !settings.mentions_only {
                    can.push(Do::Set(RoomSetting::MentionsOnly, true));
                }
                if !settings.muted {
                    can.push(Do::Set(RoomSetting::Muted, true));
                }
            } else {
                can.push(Do::Set(RoomSetting::Muted, !settings.muted));
            }
            match self.open_calls.get(room) {
                _ if self.archived.contains(room) => {}
                Some(open) if self.in_call.as_ref().is_some_and(|(of, call)| of == room && *call == open.call) => can.push(Do::LeaveCall),
                Some(open) if self.held.has(open.call) => {}
                Some(open) => can.push(if self.elsewhere(open) { Do::MoveCall } else { Do::JoinCall }),
                None if !self.may_call(room) => {}
                None => can.extend([Do::Call { video: false }, Do::Call { video: true }]),
            }
        }
        can.extend(self.can_hold().then_some(Do::Hold));
        can.extend(self.can_ring_in().then_some(Do::RingIn));
        can.extend(self.can_split().then_some(Do::Groups));
        can.extend(self.in_group().then_some(Do::LeaveGroup));
        can.extend((!self.held_calls().is_empty()).then_some(Do::Resume));
        can.extend(self.call_muted().map(|_| Do::Mute));
        can.extend(self.camera_on().map(|_| Do::Camera));
        can.extend(self.hand_up().map(|_| Do::Hand));
        can.extend(self.call_popped_out().map(|_| Do::CallWindow));
        can.extend(self.leads_call().then_some(Do::MuteOthers));
        can.extend(self.chooses_presenters().then_some(Do::Presenters));
        can.extend(self.screen_on().map(|on| if on { Do::StopSharing } else { Do::Share }));
        can.extend(self.sound_offered().then_some(if self.pictures.has_camera { Do::Devices } else { Do::Sound }));
        can.extend(self.tone_on().map(|_| Do::Tone));
        can.extend(self.sounds_muted().map(|_| Do::Sounds));
        if self.quiet_offered() {
            can.push(if self.quiet_paused() { Do::EndPause } else { Do::Pause });
            can.push(Do::Quiet);
        }
        can.extend(self.status_known().then_some(Do::Status));
        can.extend(self.absence_known().then_some(Do::Away));
        can.extend(self.work_hours_known().then_some(Do::WorkHours));
        if self.directory.offered {
            can.extend([Do::People, Do::OwnCard]);
        }
        if self.colors_offered() {
            can.push(Do::Colors);
            can.extend([Sizing::Larger, Sizing::Smaller, Sizing::Usual].map(Do::Size));
        }
        can.extend(self.own_devices.offered.then_some(Do::OwnDevices));
        can.extend(self.reports_listed().then_some(Do::Reports));
        if self.administration.offered {
            can.extend([Do::Administration, Do::ServerRooms]);
        }
        can.extend(self.sets_look().then_some(Do::ServerLook));
        can.extend(self.sets_rules().then_some(Do::ServerRules));
        can.extend(self.changes_groups().then_some(Do::ServerGroups));
        can.extend(self.looks_into().then_some(Do::LookInto));
        can.extend(self.sends_later().then_some(Do::Waiting));
        let writes = self.rooms.selected().is_some_and(|room| self.takes_posts(room));
        can.extend(writes.then_some(Do::Emoji));
        can.extend((self.polls.offered && writes).then_some(Do::Poll));
        can.extend((self.stickers.offered && writes).then_some(Do::Stickers));
        can.extend(self.rooms.selected().is_some_and(|room| self.tabs.may_change(room)).then_some(Do::EditTabs));
        if let Some(opens) = self.saved_file_offers() {
            can.extend(opens.then_some(Do::OpenSaved));
            can.push(Do::ShowSaved);
        }
        can.extend(self.feedback.offered.then_some(Do::Feedback));
        can.extend(self.about_offered().then_some(Do::About));
        can.extend([Do::Keys, Do::SignOut]);
        can
    }

    /// Whether an area of the title bar is open, which is there instead of the rooms and the conversation.
    pub(crate) fn area_open(&self) -> bool {
        self.activity_filter.is_some() || self.calendar.open || self.saved_view || self.files_view.is_some() || self.calls_page.open
    }

    /// Do it, as its button does. True when it says where the focus goes.
    fn run(&mut self, ctx: &Context, what: Do) -> bool {
        let wide = !self.go_to.narrow;
        let shown = self.room_shown().map(str::to_owned);
        let area = wide && (self.area_open() || self.find.open);
        let mut in_room = |command: fn(String) -> Command| {
            self.actions.extend(shown.clone().map(|room| Action::Room(command(room))));
            false
        };
        match what {
            Do::Find | Do::Keys => {
                self.go_to.open = Some(if what == Do::Find { Dialog::Find } else { Dialog::Keys });
                self.go_to.typed.clear();
                self.go_to.focus_first = true;
                return true;
            }
            Do::Activity => {
                self.open_activity(ActivityFilter::All);
                self.focus_to = wide.then_some(Return::Activity);
            }
            Do::Chat => {
                self.show_chat();
                self.phone_pane = PhonePane::Chats;
                self.focus_room = self.rooms.selected().map(str::to_owned);
            }
            Do::Calendar => {
                self.open_calendar();
                self.calendar.focus_button = wide;
            }
            Do::Files => {
                self.open_files();
                self.focus_to = Some(Return::Files);
            }
            Do::Saved => {
                self.open_saved();
                self.focus_to = wide.then_some(Return::Saved);
            }
            Do::Calls => {
                self.open_calls_page();
                self.focus_to = wide.then_some(Return::Calls);
            }
            Do::Search if wide => self.focus_to = Some(Return::SearchBox),
            Do::Search => self.open_find(),
            Do::Direct | Do::NewRoom | Do::NewTeam | Do::NewChannel => {
                let team = self.room_shown().and_then(|room| self.teams.of(room));
                let channel = team.map(|team| Making::Channel { team: team.team.clone(), name: team.name.clone() });
                self.show_chat();
                self.phone_pane = PhonePane::Chats;
                match (what, channel) {
                    (Do::Direct, _) => self.open_direct(None),
                    (Do::NewChannel, Some(channel)) => self.open_form(channel),
                    (Do::NewTeam, _) => self.open_form(Making::Team),
                    _ => self.open_form(Making::Room),
                }
            }
            Do::PreviousRoom | Do::NextRoom | Do::NextUnread => {
                self.step_room(what);
                return false;
            }
            Do::NextPart if area => {
                if !self.go_to.in_beside(ctx) {
                    self.focus_to = Some(Return::Area);
                } else if self.find.open {
                    self.focus_room = self.rooms.selected().map(str::to_owned);
                } else if self.calendar.open {
                    self.calendar.focus_button = true;
                } else {
                    let areas = [
                        (self.activity_filter.is_some(), Return::Activity),
                        (self.saved_view, Return::Saved),
                        (self.files_view.is_some(), Return::Files),
                        (self.calls_page.open, Return::Calls),
                    ];
                    self.focus_to = areas.into_iter().find_map(|(open, button)| open.then_some(button));
                }
            }
            Do::NextPart => {
                let writes = shown.as_ref().is_none_or(|room| self.has_message_box(room));
                let on_from_box = self.go_to.in_composer || !writes;
                if wide && on_from_box && self.go_to.beside.is_some() && !self.go_to.in_beside(ctx) {
                    if shown.is_some_and(|room| self.members.shows(&room)) {
                        self.members.focus();
                    } else {
                        self.focus_to = Some(Return::ThreadReply);
                    }
                } else if wide && (on_from_box || self.go_to.in_beside(ctx)) {
                    self.focus_room = shown;
                } else if writes {
                    self.focus_to = Some(Return::Composer);
                }
            }
            Do::Attach => {
                if let Some(room) = shown {
                    self.attach_files(&room);
                }
            }
            Do::Format => {
                self.format_bar.open = !self.format_bar.open;
                return false;
            }
            Do::Members => {
                if let Some(room) = shown {
                    self.toggle_members(&room);
                }
            }
            Do::Library => {
                if let Some(room) = shown {
                    self.open_library(&room);
                }
            }
            Do::Read => return in_room(|room| Command::Read { room }),
            Do::Unread => return in_room(|room| Command::MarkUnread { room, target: 0 }),
            Do::Call { video: false } => return in_room(|room| Command::CallStart { room, video: false }),
            Do::Call { video: true } => {
                if let Some(room) = shown {
                    self.video_call_started(&room);
                    self.actions.push(Action::Room(Command::CallStart { room, video: true }));
                }
                return false;
            }
            Do::Set(setting, on) => {
                self.actions.extend(shown.map(|room| Action::Room(Command::SetRoomSetting { room, setting, on })));
                return false;
            }
            Do::JoinCall | Do::MoveCall | Do::LeaveCall => {
                if let Some(room) = shown
                    && let Some(call) = self.open_calls.get(&room).map(|open| open.call)
                {
                    let command = if what == Do::LeaveCall { Command::CallLeave { room, call } } else { Command::CallJoin { room, call } };
                    self.actions.push(Action::Room(command));
                }
                return false;
            }
            Do::Answer => self.answer(false),
            Do::Hold => {
                self.hold(None);
                return false;
            }
            Do::RingIn => {
                self.open_ring_in();
                return false;
            }
            Do::Groups => {
                self.open_groups();
                return false;
            }
            Do::LeaveGroup => {
                self.leave_group();
                return false;
            }
            Do::Resume => {
                self.resume_last();
                return false;
            }
            Do::Tone => {
                self.toggle_tone();
                return false;
            }
            Do::Sounds => {
                self.toggle_sounds();
                return false;
            }
            Do::Mute => {
                self.toggle_mute();
                return false;
            }
            Do::Camera => {
                self.toggle_camera();
                return false;
            }
            Do::Hand => {
                self.toggle_hand();
                return false;
            }
            Do::CallWindow => {
                self.toggle_call_window();
                return false;
            }
            Do::MuteOthers => {
                self.call_act(crewcraft_client_core::call_acts::CallAct::MuteOthers);
                return false;
            }
            Do::Presenters => self.open_presenters(),
            Do::Share | Do::StopSharing => {
                // The dialog, if there is one, opens only when the app has looked for the screens.
                self.toggle_screen(self.go_to.before);
                return false;
            }
            Do::Pause | Do::EndPause => {
                self.pause_notifications(what == Do::Pause);
                return false;
            }
            Do::Quiet => self.open_quiet(),
            Do::List(show) => {
                self.show_chat();
                self.phone_pane = PhonePane::Chats;
                self.show_rooms = show;
                self.focus_shown = true;
            }
            Do::Sound | Do::Devices => {
                let opener = self.go_to.before.take();
                self.open_sound(opener);
            }
            Do::Sections => {
                let opener = self.go_to.before.take();
                self.open_sections(opener);
            }
            Do::Size(sizing) => {
                self.change_size(ctx, sizing);
                return false;
            }
            Do::Colors => {
                let opener = self.go_to.before.take();
                self.open_colors(opener);
            }
            Do::About => {
                let opener = self.go_to.before.take();
                self.open_about(opener);
            }
            Do::Feedback => {
                let opener = self.go_to.before.take();
                self.open_feedback(opener);
            }
            Do::OwnDevices => {
                let opener = self.go_to.before.take();
                self.open_own_devices(opener);
            }
            Do::Poll => self.new_poll(),
            Do::Stickers => self.open_stickers(),
            Do::EditTabs => {
                if let Some(room) = self.rooms.selected().map(str::to_owned) {
                    self.edit_tabs(&room);
                }
            }
            Do::Emoji => self.open_emoji(),
            Do::Record => {
                if let Some(room) = shown {
                    self.record(&room);
                }
                return self.recording();
            }
            Do::Waiting => {
                let opener = self.go_to.before.take();
                self.open_waiting(opener);
            }
            Do::Administration => {
                let opener = self.go_to.before.take();
                self.open_administration(opener);
            }
            Do::ServerRooms => {
                let opener = self.go_to.before.take();
                self.open_server_rooms(opener);
            }
            Do::ServerLook => {
                let opener = self.go_to.before.take();
                self.open_server_look(opener);
            }
            Do::ServerRules => {
                let opener = self.go_to.before.take();
                self.open_server_rules(opener);
            }
            Do::ServerGroups => {
                let opener = self.go_to.before.take();
                self.open_server_groups(opener);
            }
            Do::LookInto => {
                let opener = self.go_to.before.take();
                self.open_look_into(opener);
            }
            Do::Reports => {
                let opener = self.go_to.before.take();
                self.open_reports(opener);
            }
            Do::Status => {
                let opener = self.go_to.before.take();
                self.open_status(opener);
            }
            Do::Away => {
                let opener = self.go_to.before.take();
                self.open_absence(opener);
            }
            Do::WorkHours => {
                let opener = self.go_to.before.take();
                self.open_work_hours(opener);
            }
            Do::People | Do::OwnCard => {
                let opener = self.go_to.before.take();
                if what == Do::People { self.open_directory(opener) } else { self.open_card("", opener) }
            }
            Do::OpenSaved | Do::ShowSaved => {
                self.actions.push(if what == Do::OpenSaved { Action::OpenSaved } else { Action::ShowSaved });
                return false;
            }
            Do::SignOut => self.actions.push(Action::SignOut),
        }
        true
    }

    /// Open the room above or below the open one, or the next with something unread, in the order of the list.
    fn step_room(&mut self, what: Do) {
        let Listed { groups, .. } = self.listed_rooms(self.go_to.narrow);
        // The keys pass over the rooms of a folded section; what is unread is found there too.
        let folded = |group: &Group| group.folded && what != Do::NextUnread;
        let shown = groups.iter().flat_map(|group| group.rooms.iter().filter(|row| row.selected || !folded(group)));
        let rows: Vec<_> = shown.collect();
        let at = rows.iter().position(|row| row.selected);
        let next = match what {
            Do::PreviousRoom => at.map_or(rows.last(), |at| at.checked_sub(1).and_then(|at| rows.get(at))).copied(),
            Do::NextRoom => at.map_or(rows.first(), |at| rows.get(at + 1)).copied(),
            _ => {
                let from = at.map_or(0, |at| at + 1);
                rows.iter().copied().cycle().skip(from).take(rows.len()).find(|row| row.unread > 0 && !self.rooms.settings(&row.name).muted)
            }
        };
        match next.map(|row| row.name.clone()) {
            Some(room) => self.go_to_room(&room),
            None if what == Do::NextUnread => self.announce("No room has unread messages.".to_owned()),
            None => {}
        }
    }

    pub(crate) fn go_to_room(&mut self, room: &str) {
        self.show_chat();
        self.results = None;
        self.unfold(room);
        self.open_room(room, true);
        self.phone_pane = PhonePane::Conversation;
        self.announce(format!("Opened {}.", self.label(room)));
    }

    /// Act on the keys pressed, before anything is drawn that would take them.
    pub(crate) fn command_keys(&mut self, ui: &mut Ui) {
        self.go_to.narrow = phone_layout(ui);
        if self.go_to_open() || self.dialog_open() {
            return;
        }
        let can = self.can_do();
        let pressed = KEYS.into_iter().filter(|(.., what)| *what == Do::Find || can.contains(what));
        let pressed = ui.input_mut(|input| pressed.into_iter().find(|(modifiers, key, _)| take(input, *modifiers, *key)));
        if let Some((.., what)) = pressed {
            self.go_to.before = ui.memory(|memory| memory.focused());
            self.run(ui.ctx(), what);
        }
    }

    /// The keys pressed in the call's own window.
    pub(crate) fn call_keys(&mut self, ui: &mut Ui) {
        self.size_keys(ui);
        let can = self.can_do();
        let pressed = KEYS.into_iter().filter(|(.., what)| CALL_KEYS.contains(what) && can.contains(what));
        if let Some((.., what)) = ui.input_mut(|input| pressed.into_iter().find(|(modifiers, key, _)| take(input, *modifiers, *key))) {
            self.run(ui.ctx(), what);
        }
    }

    pub(crate) fn go_to_open(&self) -> bool {
        self.go_to.open.is_some()
    }

    /// The app bar's button for the box, for those who do not know its keys.
    pub(crate) fn go_to_button(&mut self, ui: &mut Ui) {
        let button = app_bar_button(ui, 40.0, self.go_to_open(), "Go to");
        if button.clicked() {
            self.go_to.before = Some(button.id);
            self.run(ui.ctx(), Do::Find);
        }
        button.on_hover_text(Do::Find.keys(ui.ctx()));
    }

    /// Focus goes to `control` once the dialog over it is gone.
    pub(crate) fn give_focus_back(&mut self, control: Option<Id>) {
        self.go_to.give_back = control;
    }

    /// Hand it over once the window is drawn without the dialog: under it, a control cannot take the focus.
    pub(crate) fn hand_focus_back(&mut self, ui: &Ui) {
        if let Some(control) = self.go_to.give_back.take() {
            ui.memory_mut(|memory| memory.request_focus(control));
            ui.ctx().request_repaint();
        }
    }

    /// Put the dialog away, with focus back where it was.
    pub(crate) fn close_go_to(&mut self) {
        self.go_to.open = None;
        self.go_to.give_back = self.go_to.before.take();
    }

    /// The dialog that is open, over whatever the window shows. Esc closes it.
    pub(crate) fn go_to_ui(&mut self, ui: &mut Ui) {
        let Some(dialog) = self.go_to.open else {
            self.hand_focus_back(ui);
            return;
        };
        let mut chosen = None;
        let id = Id::unique("crewcraft-go-to");
        // Hung from the top, so that it stays in its place while what it lists gets shorter.
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 48.0));
        let shown = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((ui.ctx().content_rect().width() - 60.0).min(460.0));
            crate::touch_sized(ui);
            match dialog {
                Dialog::Find => chosen = self.find_ui(ui),
                Dialog::Keys => return self.keys_ui(ui),
            }
            false
        });
        if let Some(choice) = chosen {
            self.close_go_to();
            if self.choose(ui.ctx(), choice) {
                self.go_to.give_back = None;
            }
        } else if shown.inner || shown.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            self.close_go_to();
        }
    }

    /// True when the choice says where the focus goes.
    fn choose(&mut self, ctx: &Context, choice: Choice) -> bool {
        match choice {
            Choice::Do(what) => {
                // The list of the keys opens over the same place, so the same control gets focus back.
                self.go_to.before = self.go_to.give_back;
                return self.run(ctx, what);
            }
            Choice::Person(typed) => {
                self.show_chat();
                self.phone_pane = PhonePane::Chats;
                self.open_direct(Some(typed));
            }
            Choice::Room(room) => {
                self.list_all_rooms();
                self.go_to_room(&room);
                if self.has_message_box(&room) {
                    self.focus_to = Some(Return::Composer);
                } else {
                    self.focus_room = Some(room);
                }
            }
        }
        true
    }

    /// The choices for what was typed, with their keys, and whether rooms were left out.
    fn choices(&self, ctx: &Context) -> (Vec<(Choice, String, String)>, bool) {
        let typed = self.go_to.typed.trim();
        let commands = typed.strip_prefix('/');
        let typed = commands.unwrap_or(typed).trim();
        let mut rooms = Vec::new();
        if commands.is_none() {
            let listed = self.rooms.rows().into_iter().chain(self.rooms.hidden_rows());
            rooms = listed.filter(|row| !(row.selected && typed.is_empty())).filter_map(|row| Some((fit(&row.label, typed)?, row))).collect();
            // As typed first; before anything is typed, what is unread.
            rooms.sort_by_key(|(fit, row)| (*fit, typed.is_empty() && (row.unread == 0 || self.rooms.settings(&row.name).muted)));
        }
        let more = rooms.len() > MOST_ROOMS;
        let mut choices: Vec<_> = rooms
            .into_iter()
            .take(MOST_ROOMS)
            .map(|(_, row)| {
                let label = room_label(&row, self.rooms.settings(&row.name), self.has_unsent(&row.name));
                (Choice::Room(row.name), label, String::new())
            })
            .collect();
        let mut can: Vec<_> = self.can_do().into_iter().filter_map(|what| Some((fit(what.label(), typed)?, what))).collect();
        can.sort_by_key(|(fit, _)| *fit);
        choices.extend(can.into_iter().map(|(_, what)| (Choice::Do(what), what.label().to_owned(), what.keys(ctx))));
        if commands.is_none() && !typed.is_empty() && self.direct.offered() {
            choices.push((Choice::Person(typed.to_owned()), format!("Find people: {typed}"), String::new()));
        }
        (choices, more)
    }

    fn find_ui(&mut self, ui: &mut Ui) -> Option<Choice> {
        ui.heading("Go to");
        let label = ui.label("Room, person or command");
        let id = ui.make_persistent_id("crewcraft-go-to-typed");
        let down = ui.memory(|memory| memory.has_focus(id)) && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown));
        let typed = ui.add(crate::one_line(&mut self.go_to.typed).id(id).desired_width(f32::INFINITY)).labelled_by(label.id);
        if std::mem::take(&mut self.go_to.focus_first) {
            typed.request_focus();
        }
        let (choices, more) = self.choices(ui.ctx());
        if typed.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
            // With nothing to take, the box keeps the focus.
            typed.request_focus();
            return choices.into_iter().next().map(|(choice, ..)| choice);
        }
        let found = match choices.len() {
            0 => "Nothing matches.".to_owned(),
            count => format!("{count} found. Enter takes the first; Down goes to the list."),
        };
        live_label(ui, "crewcraft-go-to-found", RichText::new(found).weak());
        if more {
            ui.weak("Type a name to see more rooms.");
        }
        let mut chosen = None;
        ScrollArea::vertical().id_salt(("go-to", &self.go_to.typed)).max_height(340.0).auto_shrink([false, true]).show(ui, |ui| {
            for (index, (choice, text, keys)) in choices.into_iter().enumerate() {
                let button = ui.add_sized([ui.available_width(), 28.0], Button::new(&text).truncate().right_text(RichText::new(&keys).weak()));
                // The keys are no part of its name.
                ui.ctx().accesskit_node_builder(button.id, |node| {
                    node.set_label(text);
                    if !keys.is_empty() {
                        node.set_keyboard_shortcut(keys);
                    }
                });
                if down && index == 0 {
                    button.request_focus();
                }
                if button.gained_focus() {
                    button.scroll_to_me(None);
                }
                if button.clicked() {
                    chosen = Some(choice);
                }
            }
        });
        chosen
    }

    /// The list of the keys. True when the person is done with it.
    fn keys_ui(&mut self, ui: &mut Ui) -> bool {
        ui.heading("Keyboard shortcuts");
        ui.label("Some work only where there is something for them to do.");
        ScrollArea::vertical().id_salt("shortcuts").max_height(ui.ctx().content_rect().height() - 180.0).show(ui, |ui| {
            // Nothing in it takes the focus, so the arrows scroll it.
            let step = |key: Key, by: f32| ui.input(|input| input.num_presses(key)) as f32 * by;
            ui.scroll_with_delta(vec2(0.0, step(Key::ArrowUp, 60.0) + step(Key::ArrowDown, -60.0)));
            let commands = KEYS.map(|(.., what)| (what.keys(ui.ctx()), what.label().to_owned()));
            let others = OTHER_KEYS.map(|(keys, label)| (keys.to_owned(), label.to_owned()));
            let all = commands.into_iter().chain(format_bar::keys(ui.ctx())).chain(others);
            if ui.available_width() < TWO_COLUMNS {
                for (keys, label) in all {
                    ui.strong(keys);
                    ui.label(label);
                    ui.add_space(6.0);
                }
                return;
            }
            Grid::new("crewcraft-shortcuts").num_columns(2).min_row_height(0.0).spacing([24.0, 6.0]).show(ui, |ui| {
                for (keys, label) in all {
                    ui.strong(keys);
                    ui.label(label);
                    ui.end_row();
                }
            });
        });
        let done = ui.button("Done");
        if std::mem::take(&mut self.go_to.focus_first) {
            done.request_focus();
        }
        done.clicked()
    }
}
