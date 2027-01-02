//! The person's own devices (T469): the dialog that lists them, signs one out, or removes one that is lost. It also makes the
//! link that adds another one (T630), after a code of the person's authenticator when the server asks for that.
//!
//! Owns: the dialog and the devices as the server last listed them. The list is read when the dialog opens and after every
//! change; the dialog says what a change did when the new list is here. The link is gone when the dialog closes. Not to be mixed up with `sound.rs`, which chooses
//! the microphone, speaker and camera.

use crewcraft_client_core::devices::{AuthenticatorCode, EndDevice, OwnDevice};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::{Invited, NotInvited};
use egui::{Align2, Button, Id, Key, Label, RichText, ScrollArea, Ui, vec2};

use zeroize::Zeroizing;

use crate::administration::link_ui;
use crate::new_room::part;
use crate::{Action, Clock, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, entered, focus_if, live_label, secret_field, shown_time};

const YOUR_DEVICES: &str = "Your devices";

/// A control of the dialog that keyboard focus moves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Done,
    /// The Remove button of the device with this number, or the one that says it again.
    Remove(u64),
    /// The authenticator's code, and the button that copies the link.
    Code,
    Copy,
}

/// How far the person is with another device.
#[derive(Default)]
enum Adding {
    #[default]
    Not,
    /// The server was asked, with or without a code.
    Asked,
    Code,
    Link(Invited),
}

#[derive(Default)]
pub(crate) struct OwnDevices {
    pub(crate) offered: bool,
    /// Whether the person can add another device by themself.
    pub(crate) invites: bool,
    adding: Adding,
    code: Zeroizing<String>,
    /// `None` until the first list is here.
    list: Option<Vec<OwnDevice>>,
    pub(crate) open: bool,
    /// The control that opened the dialog.
    opener: Option<Id>,
    /// The device that is to be removed, once the person says so again.
    removing: Option<u64>,
    /// What the last change did or why it could not be made.
    says: String,
    /// What a change that was sent does, once the new list is here.
    sent: Option<String>,
    focus_to: Option<Focus>,
}

impl OwnDevices {
    pub(crate) fn told(&mut self, list: Vec<OwnDevice>) {
        if self.removing.is_some_and(|number| list.iter().all(|device| device.number != number)) {
            self.removing = None;
        }
        self.list = Some(list);
        if let Some(says) = self.sent.take() {
            self.says = says;
            // The button that was pressed may be gone.
            self.focus_to = Some(Focus::Done);
        }
    }

    pub(crate) fn failed(&mut self, why: String) {
        self.sent = None;
        self.says = why;
    }

    /// What came of asking for the link.
    pub(crate) fn invited(&mut self, answer: Result<Invited, NotInvited>) {
        if !matches!(self.adding, Adding::Asked) {
            return;
        }
        (self.adding, self.says, self.focus_to) = match answer {
            Ok(invited) => (Adding::Link(invited), "Here is the link for your other device.".to_owned(), Some(Focus::Copy)),
            Err(NotInvited::CodeNeeded) => (Adding::Code, String::new(), Some(Focus::Code)),
            Err(NotInvited::CodeWrong) => {
                (Adding::Code, "That code was not accepted. Wait until your authenticator shows the next one.".to_owned(), Some(Focus::Code))
            }
            Err(NotInvited::Because(why)) => (Adding::Not, why, Some(Focus::Done)),
        };
    }
}

impl Window {
    /// The button that opens the dialog: in the title bar, or `wide` in a phone's Account pane.
    /// What the button says, when there is one.
    pub(crate) fn own_devices_button_text(&self) -> Option<&'static str> {
        self.own_devices.offered.then_some(YOUR_DEVICES)
    }

    pub(crate) fn own_devices_button(&mut self, ui: &mut Ui, wide: bool) {
        if !self.own_devices.offered {
            return;
        }
        let button = Button::new(YOUR_DEVICES);
        let button = if wide { ui.add_sized([ui.available_width(), TOUCH_TARGET], button) } else { ui.add(button) };
        if button.clicked() {
            self.open_own_devices(Some(button.id));
        }
    }

    pub(crate) fn open_own_devices(&mut self, opener: Option<Id>) {
        // What was listed last may be old, but shows at once; the new list follows.
        let OwnDevices { offered, invites, list, .. } = std::mem::take(&mut self.own_devices);
        self.own_devices = OwnDevices { offered, invites, list, open: true, opener, focus_to: Some(Focus::Done), ..OwnDevices::default() };
        self.actions.push(Action::Room(Command::ListDevices));
    }

    /// The dialog, over whatever the window shows. Esc closes it, or the question in it first.
    pub(crate) fn own_devices_ui(&mut self, ui: &mut Ui) {
        if !self.own_devices.open {
            return;
        }
        let clock = self.clock;
        let form = &mut self.own_devices;
        let mut wanted = None;
        let mut close = false;
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-own-devices");
        // Hung from the top, so that it stays in its place while what it lists changes.
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(460.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            ui.heading("Your devices");
            live_label(ui, "crewcraft-own-devices-says", RichText::new(&form.says));
            // As high as what it lists, also right when the list gets longer: by itself it keeps to the height the dialog had.
            let height = screen.y - 170.0;
            let list = ScrollArea::vertical().id_salt("own-devices").max_height(height).min_scrolled_height(height).auto_shrink([false, true]);
            list.show(ui, |ui| {
                let link = matches!(form.adding, Adding::Link(_));
                if !link {
                ui.label("Sign out a device you left signed in: whoever uses it next must sign in again. Remove one that is lost, or that you gave away: it is never let in again.");
                ui.add_space(8.0);
                }
                if form.invites {
                    ui.scope_builder(egui::UiBuilder::new().scope_id(Id::unique("crewcraft-add-device")), |ui| {
                        wanted = add_ui(ui, &form.adding, &mut form.code, &mut form.focus_to, clock);
                    });
                    ui.add_space(8.0);
                }
                // The link has the dialog to itself: on a small screen there is no room for more.
                if link {
                    return;
                }
                let Some(list) = &form.list else {
                    ui.label(if form.says.is_empty() { "Reading the list…" } else { "The list could not be read." });
                    return;
                };
                for device in list {
                    let number = device.number;
                    part(ui, ("own-device", &number.to_string()), |ui| {
                        wanted = device_ui(ui, device, form.removing == Some(number), &mut form.focus_to, |ms| shown_time(clock, ms)).or(wanted.take());
                    });
                }
                if list.iter().any(|device| device.signed_in && !device.this) && ui.button("Sign out all other devices").clicked() {
                    wanted = Some(Wanted::End(EndDevice::SignOutOthers, "All your other devices are signed out.".to_owned()));
                }
            });
            let done = ui.button("Done");
            focus_if(&mut form.focus_to, Focus::Done, &done);
            close = done.clicked();
        });
        let escape = dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape));
        match wanted {
            Some(Wanted::Ask(number)) => (form.removing, form.focus_to) = (Some(number), Some(Focus::Remove(number))),
            Some(Wanted::Keep(number)) => (form.removing, form.focus_to) = (None, Some(Focus::Remove(number))),
            // One change at a time: its answer is what the dialog says next.
            Some(Wanted::End(end, done)) if form.sent.is_none() => {
                form.says.clear();
                (form.removing, form.sent) = (None, Some(done));
                self.actions.push(Action::Room(Command::EndDevice { end }));
            }
            Some(Wanted::Link(code)) => {
                form.says.clear();
                form.code = Zeroizing::default();
                form.adding = Adding::Asked;
                self.actions.push(Action::Room(Command::InviteDevice { code }));
            }
            Some(Wanted::Copied) => form.says = "The link is copied.".to_owned(),
            Some(Wanted::End(..)) | None => {}
        }
        let form = &mut self.own_devices;
        if escape && let Some(number) = form.removing.take() {
            form.focus_to = Some(Focus::Remove(number));
        } else if close || escape {
            form.open = false;
            let opener = form.opener.take();
            self.give_focus_back(opener);
        }
    }
}

/// What the person pressed.
enum Wanted {
    /// Ask whether to remove this device.
    Ask(u64),
    Keep(u64),
    /// Do it, and what it did in words.
    End(EndDevice, String),
    /// Make the link for another device.
    Link(Option<AuthenticatorCode>),
    Copied,
}

/// Adding another device: the button, the code that proves who asks, and the link.
fn add_ui(ui: &mut Ui, adding: &Adding, code: &mut Zeroizing<String>, focus_to: &mut Option<Focus>, clock: Option<Clock>) -> Option<Wanted> {
    match adding {
        Adding::Not => ui.button("Add another device").clicked().then_some(Wanted::Link(None)),
        Adding::Asked => {
            ui.label("Making a link…");
            None
        }
        Adding::Code => {
            ui.label("To add a device, type the code your authenticator app shows. It proves that it is you.");
            let field = secret_field(ui, "Authenticator code", code, false);
            focus_if(focus_to, Focus::Code, &field);
            let digits = AuthenticatorCode::new(code.trim());
            let enter = entered(ui, &[field], digits.is_some());
            let pressed = ui.add_enabled(digits.is_some(), Button::new("Make a link")).clicked();
            digits.filter(|_| pressed || enter).map(|digits| Wanted::Link(Some(digits)))
        }
        Adding::Link(invited) => {
            let until = shown_time(clock, invited.expires_ms);
            ui.label(format!("Install CrewCraft on the other device and open this link there. It works once, until {until}, and is shown only now. Keep it to yourself."));
            ui.label("When that device is added, your other devices, this one too, ask you to sign in again.");
            link_ui(ui, &invited.link, |button| focus_if(focus_to, Focus::Copy, button)).then_some(Wanted::Copied)
        }
    }
}

/// One device, with what can be done with it. `asking`: whether it is to be removed.
fn device_ui(ui: &mut Ui, device: &OwnDevice, asking: bool, focus_to: &mut Option<Focus>, time: impl Fn(u64) -> String) -> Option<Wanted> {
    let OwnDevice { number, name, this, signed_in, added_ms, seen_ms } = device;
    let mut wanted = None;
    let title = if *this { format!("{name} (this device)") } else { name.clone() };
    ui.add(Label::new(RichText::new(title).strong()).wrap());
    let state = if *signed_in { "Signed in" } else { "Signed out" };
    // A server that restarted knows of no later use, so this does not say that there was none.
    let seen = if *this { String::new() } else { format!(" Last known use: {}.", time(*seen_ms)) };
    ui.add(Label::new(format!("{state}.{seen} Added: {}. Device {number}.", time(*added_ms))).wrap());
    if *this {
        ui.add_space(8.0);
        return None;
    }
    if asking {
        ui.add(Label::new(format!("Remove {name}? To use CrewCraft on it again you need a new invitation.")).wrap());
    }
    ui.horizontal_wrapped(|ui| {
        // Its name says which device it is for, and two devices may have one name.
        let button = |ui: &mut Ui, text: &str| {
            let button = ui.button(text);
            ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("{text}: {name}, device {number}")));
            button
        };
        if asking {
            let yes = button(ui, "Remove");
            focus_if(focus_to, Focus::Remove(*number), &yes);
            if yes.clicked() {
                wanted = Some(Wanted::End(EndDevice::Remove(*number), format!("{name} is removed.")));
            }
            if button(ui, "Keep").clicked() {
                wanted = Some(Wanted::Keep(*number));
            }
            return;
        }
        if *signed_in && button(ui, "Sign out").clicked() {
            wanted = Some(Wanted::End(EndDevice::SignOut(*number), format!("{name} is signed out.")));
        }
        let remove = button(ui, "Remove");
        focus_if(focus_to, Focus::Remove(*number), &remove);
        if remove.clicked() {
            wanted = Some(Wanted::Ask(*number));
        }
    });
    ui.add_space(8.0);
    wanted
}
