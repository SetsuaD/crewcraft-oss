//! What the window says before this device's access to the server runs out (task T242d).
//!
//! Owns: the sentence and where it shows. Called by `lib.rs`: `apply` with the controller's `Update::Access`, the
//! sign-in screen, and `ui` for the line above the chat. Nothing here has a button: the way out, a new invitation link,
//! is the sign-in screen's (T417).
//!
//! A device's certificate is renewed by the signed-in app itself (T242b), so in the chat there is something to say
//! only when that did not work. At the sign-in screen there always is, because signing in is what renews it.

use egui::{RichText, Ui};

use crate::{Window, live_label};

/// This device's access is about to run out, or has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessEnds {
    /// In `days` whole days, 0 for less than one. `renewable` until a renewal was tried and did not work.
    In { days: u32, renewable: bool },
    /// It ran out: only a new invitation lets this device in again.
    Over,
}

impl Window {
    /// The sentence on the sign-in screen. Call it in a scope that is always there: the message may come or change while
    /// the person types in a field below it, which must keep its id and so the focus.
    pub(crate) fn access_sign_in_ui(&self, ui: &mut Ui) {
        let text = match self.access {
            None => return,
            Some(AccessEnds::In { days, renewable: true }) => {
                format!("This device's access runs out in {}. Sign in before then, and CrewCraft renews it for you.", in_days(days))
            }
            Some(AccessEnds::In { days, renewable: false }) => not_renewed(days),
            Some(AccessEnds::Over) => {
                "This device's access ran out. Ask your administrator for a new invitation link, then choose Use a new invitation link below."
                    .to_owned()
            }
        };
        live_label(ui, "crewcraft-access", RichText::new(text).color(ui.visuals().warn_fg_color));
    }

    /// The sentence for the line above the chat, if there is one.
    pub(crate) fn access_in_chat(&self) -> Option<String> {
        match self.access? {
            AccessEnds::In { renewable: true, .. } => None,
            AccessEnds::In { days, renewable: false } => Some(not_renewed(days)),
            AccessEnds::Over => Some(
                "This device's access ran out. Ask your administrator for a new invitation link, then sign out and choose Use a new invitation link."
                    .to_owned(),
            ),
        }
    }
}

fn not_renewed(days: u32) -> String {
    format!(
        "This device's access runs out in {}, and CrewCraft could not renew it. It tries again while you are signed in. If this message stays, ask \
         your administrator for a new invitation link.",
        in_days(days)
    )
}

fn in_days(days: u32) -> String {
    match days {
        0 => "less than a day".to_owned(),
        1 => "1 day".to_owned(),
        days => format!("{days} days"),
    }
}
