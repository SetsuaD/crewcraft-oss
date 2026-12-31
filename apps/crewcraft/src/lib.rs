//! Authenticated chat transport for the CrewCraft client.

pub mod app;
pub mod badge;
pub mod bootstrap_transport;
pub mod call_command;
pub mod call_crypto;
pub mod call_pictures;
pub mod call_sound;
pub mod chat_session;
pub mod colors_file;
pub mod computer_use;
mod connect;
pub mod device;
pub mod device_commands;
pub mod device_store;
pub mod enroll_client;
pub mod enrollment;
pub mod external_flow;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod file_chooser;
pub mod hardware_key;
pub mod ios;
#[cfg(target_os = "ios")]
pub mod ios_keys;
pub mod key_vault;
pub mod lab_client;
pub mod lab_device;
pub mod license_files;
pub mod local_clock;
pub mod loopback;
pub mod meeting_commands;
pub mod meeting_file;
mod notices;
pub mod phone_files;
pub mod phone_sound;
pub mod quiet_file;
pub mod renewal;
pub mod ringer;
pub mod room_commands;
pub mod saved_file;
pub mod second_start;
#[cfg(feature = "selftest")]
pub mod selftest;
pub mod server_endpoint;
pub mod service_cli;
pub mod service_link;
pub mod service_read_json;
pub mod signed_in;
pub mod sound_file;
pub mod ticket_file;
mod transfers;
pub mod tray;
pub mod unsent_file;
pub mod worker;
