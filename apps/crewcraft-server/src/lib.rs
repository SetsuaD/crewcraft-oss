//! Transport adapters for the CrewCraft server binary.

pub mod administration;
pub mod app_packages;
pub mod app_releases;
pub mod audit_file;
pub mod backup;
// The control socket is a Unix socket (T238); on Windows, invite, room and add-member run with the server stopped.
#[cfg(unix)]
pub mod control;
pub mod device_code;
pub mod device_session;
pub mod directory_admin;
pub mod erase;
pub mod export;
pub mod export_teams;
pub mod external_signin;
pub mod feedback;
pub mod group_admin;
pub mod guest_lab;
pub mod health;
pub mod identity_config;
pub mod import_bundle;
pub mod import_teams;
pub mod issuer_custody;
pub mod joining_admin;
pub mod keeping_admin;
pub mod lab_admin;
pub mod lab_bootstrap;
pub mod lab_installation;
pub mod lab_runtime;
pub mod lab_server;
pub mod lab_state;
mod later;
pub mod link_previews;
pub mod listener;
pub mod media_check;
pub mod media_link;
pub mod person_admin;
pub mod room_admin;
pub mod rules_admin;
pub mod server_install;
pub mod server_look;
pub mod server_name;
pub mod service_admin;
pub mod service_refusals;
pub mod stored_device_auth;
