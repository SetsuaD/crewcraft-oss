//! What an administrator learns about the server's people (task T572), as the worker tells it to the window.
//!
//! Owns: `Administered` and `Invited`. Called by: `desktop-ui`'s dialog and the app's worker and command line.

use crewcraft_client_core::administration::{Farewell, Listed};
use crewcraft_client_core::devices::OwnDevice;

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
    /// How much changed; 0 when it was so already.
    Done(u64),
}

/// An invitation as it is passed on. Whoever has the link can use it, so `Debug` does not show it.
#[derive(Clone, PartialEq, Eq)]
pub struct Invited {
    pub link: String,
    pub expires_ms: u64,
}

impl std::fmt::Debug for Invited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invited").field("expires_ms", &self.expires_ms).finish_non_exhaustive()
    }
}
