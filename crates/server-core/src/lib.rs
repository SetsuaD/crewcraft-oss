//! Server domain logic: accounts, devices, rooms, memberships, messages and the access rules over them.
//!
//! Owns: behaviour, not transport or storage (those are traits implemented by `apps/crewcraft-server`).
//! Called by: `apps/crewcraft-server`. Calls: `crewcraft-proto`. Filled in from milestone M1 (ROADMAP.md).

pub use crewcraft_proto::PROTOCOL_VERSION;

pub mod account_journal;
pub mod account_op;
pub mod account_store;
pub mod activation;
pub mod activity;
pub mod admin;
pub mod audit;
pub mod calls;
pub mod cert_policy;
pub mod connection;
pub mod continuation;
pub mod current;
pub mod cursor_log;
pub mod devices;
pub mod direct;
pub mod dispatch;
pub mod durable;
pub mod enrollment;
pub mod file_store;
pub mod forward;
pub mod guest_gate;
pub mod guests;
pub mod html_text;
pub mod import;
pub mod import_details;
pub mod import_media;
pub mod importance;
pub mod invites;
pub mod journal;
pub mod media;
pub mod meetings;
pub mod members;
pub mod mentions;
pub mod new_room;
pub mod op;
pub mod presence;
pub mod quote;
pub mod rate_limit;
pub mod receipts;
pub mod render;
pub mod reports;
pub mod retention;
pub mod room;
pub mod room_details;
pub mod room_name;
pub mod room_search;
pub mod room_service;
pub mod seal;
pub mod search;
pub mod sections;
pub mod server;
pub mod service;
pub mod service_notice;
pub mod service_post;
pub mod service_reads;
pub mod session;
pub mod status;
pub mod unread;
pub mod upload;
pub mod versions;
pub mod writing;
