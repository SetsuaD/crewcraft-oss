//! The pace of a call's pictures (docs/CALLS.md, task T460). A screen full of small writing is one frame of some 300
//! packets. Sent all at once they do not fit in the buffers of the sockets and routers on their way, and a frame of which
//! one packet is missing is worth nothing. So the packets of pictures leave one after the other at a steady rate, and
//! everything else, the voice before all, goes past them at once.
//!
//! Used by `crewcraft-call-media` (what an app sends) and `crewcraft-media` (what the media server sends to each
//! participant). It knows no sockets and no clock: the caller sends what [`Pace::take`] gives and says what time it is.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// What may leave at once, in time: callers look at the clock every few milliseconds.
const AHEAD: Duration = Duration::from_millis(10);
/// The bytes that may wait. What comes after them is lost, like anything a network has no room for.
const MOST: usize = 2 << 20;

/// Packets of pictures on their way out, in order.
#[derive(Debug)]
pub struct Pace<T> {
    bytes_per_second: u64,
    waiting: VecDeque<(usize, T)>,
    bytes: usize,
    /// When what left so far is through at this rate.
    through: Option<Instant>,
}

/// Whether a datagram of a WebRTC session belongs to a picture: it is RTP (RFC 7983), neither its control protocol
/// (RFC 5761) nor of the payload type `voice`. The header is not encrypted.
pub fn is_picture(datagram: &[u8], voice: Option<u8>) -> bool {
    let [first, second, ..] = datagram else { return false };
    let kind = second & 0x7f;
    (128..192).contains(first) && !(64..96).contains(&kind) && Some(kind) != voice
}

impl<T> Pace<T> {
    pub fn new(bytes_per_second: u32) -> Self {
        Self { bytes_per_second: u64::from(bytes_per_second.max(1)), waiting: VecDeque::new(), bytes: 0, through: None }
    }

    /// `packet` of `size` bytes waits for its turn.
    pub fn push(&mut self, size: usize, packet: T) {
        if self.bytes + size <= MOST {
            self.bytes += size;
            self.waiting.push_back((size, packet));
        }
    }

    /// Put what may leave `now` onto `out`. Returns when to call again, if something still waits.
    pub fn take(&mut self, now: Instant, out: &mut Vec<T>) -> Option<Instant> {
        while !self.waiting.is_empty() {
            let through = self.through.map_or(now, |through| through.max(now));
            if through > now + AHEAD {
                return Some(through - AHEAD);
            }
            let (size, packet) = self.waiting.pop_front()?;
            self.bytes -= size;
            self.through = Some(through + Duration::from_nanos(size as u64 * 1_000_000_000 / self.bytes_per_second));
            out.push(packet);
        }
        None
    }
}
