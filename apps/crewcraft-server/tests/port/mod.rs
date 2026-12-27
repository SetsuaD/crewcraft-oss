//! A port for a server that a test starts from a recorded address, which cannot be port zero.

use std::net::TcpListener;
use std::sync::atomic::{AtomicU16, Ordering};

/// A port that is free and stays so until the server takes it. The system gives ports from 32768 (Linux) or 49152 up
/// to whoever asks for any port, so another test could take one of those in between; it never gives these.
pub fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    // Test programs that run beside this one start elsewhere.
    let first = u16::try_from(std::process::id() % 1_000).unwrap() * 16;
    (0..1_000)
        .map(|_| 12_000 + (first + NEXT.fetch_add(1, Ordering::Relaxed)) % 16_000)
        .find(|port| TcpListener::bind(("0.0.0.0", *port)).is_ok())
        .unwrap()
}
