//! The page a guest joins a meeting on (docs/MEETINGS.md "The guest's page", task T370l): Rust compiled for the browser,
//! with no JavaScript of our own. The guest entrance serves it.
//!
//! - [`visit`]: what a visit goes through and what is asked of the server. It needs no browser.
//! - [`frames`]: the encryption of what is said and shown, frame by frame. It needs no browser either.
//! - `page`: the page's parts, and what is done when something is pressed.
//! - `call`: the connection to the media server, the camera, the microphone and the screen.
//! - `worker`: `frames` in the browser. The browser hands frames only to a program beside the page, which is this one
//!   again.
//! - `js`: the few functions of the browser that `web-sys` does not declare yet.

mod call;
pub mod frames;
mod js;
mod page;
pub mod visit;
mod worker;

/// Begin: as the page, or beside it.
pub fn start() {
    if js::beside_the_page() { worker::start() } else { page::start() }
}
