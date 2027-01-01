//! What an administrator learns about the server's people and rooms (tasks T572 to T574, T639, T654, T656 and T657), as the worker tells it to the window.
//!
//! Owns: `Administered`, `Invited` and `NotInvited`. Called by: `desktop-ui`'s dialog and the app's worker and command line.

use crewcraft_client_core::administration::{Farewell, Listed, ListedRoom};
use crewcraft_client_core::devices::OwnDevice;
use crewcraft_client_core::keeping::Kept;
use crewcraft_client_core::members::MemberRole;
use crewcraft_client_core::people_groups::GroupsNow;
use crewcraft_client_core::rules::RulesNow;
use crewcraft_client_core::server_look::LookNow;

/// The answer to an `AdminAct`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Administered {
    /// People by address, and whether there are more.
    People {
        people: Vec<Listed>,
        more: bool,
    },
    /// Somebody's devices that can still connect.
    Devices(Vec<OwnDevice>),
    Invited(Invited),
    /// What it means that somebody leaves, or meant (task T573).
    Farewell(Farewell),
    /// Rooms by their short names, and whether there are more.
    Rooms {
        rooms: Vec<ListedRoom>,
        more: bool,
    },
    /// Who is in a room, by address, and whether there are more.
    RoomPeople {
        people: Vec<(String, MemberRole)>,
        more: bool,
    },
    /// How long messages are kept, or would be (task T639).
    Kept(Kept),
    /// How the apps of everybody look (task T654).
    Look(LookNow),
    /// What people may do (task T656).
    Rules(RulesNow),
    /// The groups of people, or who is in one (task T657).
    Groups(GroupsNow),
    /// How much changed; 0 when it was so already.
    Done(u64),
}

/// An invitation as it is passed on. Whoever has the link can use it, so `Debug` does not show it.
#[derive(Clone, PartialEq, Eq)]
pub struct Invited {
    pub link: String,
    pub expires_ms: u64,
}

/// Why a person got no invitation for another device of theirs (task T630).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotInvited {
    /// The server wants to see a code of their authenticator first.
    CodeNeeded,
    /// It did not accept the one it got.
    CodeWrong,
    Because(String),
}

impl std::fmt::Debug for Invited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invited").field("expires_ms", &self.expires_ms).finish_non_exhaustive()
    }
}
