//! A WebDAV server (RFC 4918) for the computer it runs on, so that its file manager and its programs can open a tree of
//! folders and files that is kept elsewhere (task T548).
//!
//! Owns: listening on 127.0.0.1 and nowhere else, reading requests with a limit on everything (`http.rs`, `xml.rs`), what
//! each method does (`site.rs`), locks between the programs of this computer (`locks.rs`), and what never leaves it: the
//! files that programs and systems make for themselves, and empty ones (`asides.rs`). Whoever has the files implements
//! `tree::Tree`. Called by: the app, for the libraries of rooms (T549).
//!
//! Anybody on the computer, and any page in its browser, can reach 127.0.0.1. So the address has a part of 128 random bits
//! that is another one at each start; without it the answer is that there is nothing. What a browser sends for a page is
//! refused whatever the address, and so is a request that came by another name than 127.0.0.1. Where other accounts can read the
//! address, only this person's programs are served (`peer.rs`).

mod asides;
pub mod http;
mod locks;
mod paths;
mod peer;
mod props;
mod server;
mod site;
pub mod tree;
mod xml;

pub use http::MAX_HEAD;
pub use server::Server;

/// The address of the folder at `names` below that of another folder.
#[must_use]
pub fn below(address: &str, names: &tree::Names) -> String {
    format!("{}{}/", address.trim_end_matches('/'), paths::encoded(names))
}

/// 128 random bits as 32 letters.
pub fn secret() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|why| std::io::Error::other(why.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}
