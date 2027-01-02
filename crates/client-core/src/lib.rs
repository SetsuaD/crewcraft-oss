//! Client logic shared by every CrewCraft client: connection, sync, local cache, enrollment flow.
//!
//! Owns: behaviour with no UI. Called by: `apps/crewcraft` (desktop), the web client, and the Android/iOS shells
//! (through generated bindings). Calls: `crewcraft-proto`. Filled in from milestone M2 (ROADMAP.md).

pub use crewcraft_proto::PROTOCOL_VERSION;
pub use crewcraft_proto::administration;
pub use crewcraft_proto::answers;
pub use crewcraft_proto::attendance;
pub use crewcraft_proto::call_acts;
pub use crewcraft_proto::call_groups;
pub use crewcraft_proto::call_history;
pub use crewcraft_proto::call_roles;
pub use crewcraft_proto::devices;
pub use crewcraft_proto::directory;
pub use crewcraft_proto::feedback;
pub use crewcraft_proto::file_pages;
pub use crewcraft_proto::find;
pub use crewcraft_proto::free_times;
pub use crewcraft_proto::keeping;
pub use crewcraft_proto::later;
pub use crewcraft_proto::library;
pub use crewcraft_proto::library_shares;
pub use crewcraft_proto::link_previews;
pub use crewcraft_proto::look_into;
pub use crewcraft_proto::meeting;
pub use crewcraft_proto::meeting_notes;
pub use crewcraft_proto::members;
pub use crewcraft_proto::people_groups;
pub use crewcraft_proto::pictures;
pub use crewcraft_proto::polls;
pub use crewcraft_proto::presence;
pub use crewcraft_proto::reaction;
pub use crewcraft_proto::receipts;
pub use crewcraft_proto::reports;
pub use crewcraft_proto::rules;
pub use crewcraft_proto::series;
pub use crewcraft_proto::server_look;
pub use crewcraft_proto::stickers;
pub use crewcraft_proto::suggestions;
pub use crewcraft_proto::tabs;
pub use crewcraft_proto::venues;
pub use crewcraft_proto::versions;
pub use crewcraft_proto::work_hours;
pub mod calendar;
pub mod camera_notes;
pub mod client;
pub mod guest;
pub mod inbox;
pub mod invitation;
pub mod notify;
pub mod outbox;
pub mod requests;
pub mod room_view;
pub mod sections;
pub mod session;
pub mod timeline;
