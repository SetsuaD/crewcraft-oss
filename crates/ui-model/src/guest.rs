//! Staff calendar commands and confirmed server updates for the guest lobby (T370d).

pub use crewcraft_client_core::guest::{GuestCode, GuestDecision, GuestEntry, GuestLobby, GuestMeetingChange, GuestMeetingDraft, GuestState};
pub use crewcraft_client_core::invitation::{Invitation, Method, Person, is_address, text as invitation_text};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestCommand {
    Open {
        room: String,
        meeting: u64,
    },
    ClosePanel,
    Create(GuestMeetingDraft),
    SetLobby {
        meeting: u64,
        revision: u64,
        lobby: bool,
        confirm_direct: bool,
    },
    Decide {
        meeting: u64,
        guest: u64,
        revision: u64,
        decision: GuestDecision,
    },
    CloseLink {
        meeting: u64,
        revision: u64,
    },
    /// Write the invitation as an email for the person's own mail program (T370r): to `to`, or, with `None`, to a new file in
    /// their Downloads folder.
    SaveInvitation {
        invitation: Box<Invitation>,
        to: Option<std::path::PathBuf>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestUpdate {
    /// Availability for this session. False clears the lobby and waiting counts.
    Available(bool),
    /// The fresh count for one room. Notify only for a new observed increase.
    Waiting {
        room: String,
        waiting: u32,
        notify: bool,
    },
    ClearRoom {
        room: String,
    },
    /// A confirmed roster. Only creating a meeting can return a code, whose Debug output is redacted.
    Snapshot {
        room: String,
        lobby: GuestLobby,
        code: Option<GuestCode>,
    },
    /// The link of the meeting that was just created, in an invitation to nobody yet (T370r). It comes after the `Snapshot`
    /// with the code, from a server guests can reach.
    Link(Box<Invitation>),
    Refused {
        meeting: Option<u64>,
        reason: String,
        conflict: bool,
        access_lost: bool,
        /// The selected lobby or guest is unavailable. Other lobbies in the room remain visible.
        panel_unavailable: bool,
    },
}
