//! Wire types shared by the CrewCraft server and every client (desktop, web, Android, iOS).
//!
//! Owns: the versioned request/response/event shapes. Called by: `crewcraft-server-core`, `crewcraft-client-core`.
//! Filled in by milestone M1 (ROADMAP.md).

/// Protocol version spoken by this build. A server refuses clients whose major version differs.
pub const PROTOCOL_VERSION: (u16, u16) = (0, 1);

pub mod activity;
pub mod administration;
pub mod answers;
pub mod app_update;
pub mod attendance;
pub mod bootstrap;
pub mod call_acts;
pub mod call_groups;
pub mod call_history;
pub mod call_report;
pub mod call_roles;
pub mod current;
pub mod devices;
pub mod direct;
pub mod directory;
pub mod feedback;
pub mod file_pages;
pub mod find;
pub mod forward;
pub mod frame;
pub mod free_times;
pub mod guest;
pub mod handshake;
pub mod importance;
pub mod keeping;
pub mod later;
pub mod library;
pub mod library_shares;
pub mod link_previews;
pub mod linked_room;
pub mod look_into;
pub mod media_control;
pub mod meeting;
pub mod meeting_notes;
pub mod members;
pub mod mention;
pub mod message;
pub mod more;
pub mod new_room;
pub mod people_groups;
pub mod pictures;
pub mod polls;
pub mod posting;
pub mod presence;
pub mod push;
pub mod quote;
pub mod reaction;
pub mod receipts;
pub mod renewal;
pub mod reports;
pub mod request;
pub mod room_details;
pub mod room_settings;
pub mod room_stamps;
pub mod rules;
pub mod sections;
pub mod series;
pub mod server_look;
pub mod service;
pub mod service_post;
pub mod service_read;
pub mod service_rooms;
pub mod signin;
pub mod stickers;
pub mod suggestions;
pub mod tabs;
pub mod teams;
pub mod venues;
pub mod versions;
pub mod work_hours;
pub mod writing;
