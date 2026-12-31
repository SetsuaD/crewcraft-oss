//! The pace of a call's pictures (docs/CALLS.md, task T460). A screen full of small writing is one frame of some 300
//! packets. Sent all at once they do not fit in the buffers of the sockets and routers on their way, and a frame of which
//! one packet is missing is worth nothing. So the packets of pictures leave one after the other at a steady rate, and
//! everything else, the voice before all, goes past them at once.
//!
//! WebRTC gives a lost packet up when a hundred newer ones are here (task T464). So one that is sent again goes first,
//! and for a while after that everything leaves slowly enough that there is time to ask for the next.
//!
//! Used by `crewcraft-call-media` (what an app sends) and `crewcraft-media` (what the media server sends to each
//! participant). It knows no sockets and no clock: the caller sends what [`Pace::take`] gives and says what time it is. Beside it,
//! [`Framed`] is how both of them carry a session's datagrams over a TCP connection.

mod flow;
mod framed;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub use flow::{Flow, Report};
pub use framed::Framed;

/// What may leave at once, in time: callers look at the clock every few milliseconds.
const AHEAD: Duration = Duration::from_millis(10);
/// The bytes that may wait. What comes after them is lost, like anything a network has no room for.
const MOST: usize = 2 << 20;

/// The rate for a network that loses packets, in bytes a second: a hundred packets take about 120 ms. It is still above
/// what eight cameras and a screen need together.
const CAREFUL: u64 = 900_000;
/// For how long after a packet was sent again.
const CAREFUL_FOR: Duration = Duration::from_secs(60);

/// Packets of pictures on their way out, in order, and before them those that are sent again.
#[derive(Debug)]
pub struct Pace<T> {
    bytes_per_second: u64,
    waiting: VecDeque<(usize, T)>,
    again: VecDeque<(usize, T)>,
    bytes: usize,
    /// When what left so far is through at this rate.
    through: Option<Instant>,
    /// Until when to be careful.
    careful: Option<Instant>,
}

/// Whether a datagram of a WebRTC session belongs to a picture: it is RTP (RFC 7983), neither its control protocol
/// (RFC 5761) nor of the payload type `voice`. The header is not encrypted.
pub fn is_picture(datagram: &[u8], voice: Option<u8>) -> bool {
    let [first, second, ..] = datagram else { return false };
    let kind = second & 0x7f;
    (128..192).contains(first) && !(64..96).contains(&kind) && Some(kind) != voice
}

/// Whether a picture's packet is one that was lost and is sent again: those have a payload type of their own (RFC 4588).
pub fn is_again(datagram: &[u8], again: Option<u8>) -> bool {
    datagram.get(1).is_some_and(|second| Some(second & 0x7f) == again)
}

/// What the mark that a picture is shown begins with (`crewcraft-call-crypto`). It is for those who do not get the picture.
pub const MARK: u8 = 3;

impl<T> Pace<T> {
    pub fn new(bytes_per_second: u32) -> Self {
        Self {
            bytes_per_second: u64::from(bytes_per_second.max(1)),
            waiting: VecDeque::new(),
            again: VecDeque::new(),
            bytes: 0,
            through: None,
            careful: None,
        }
    }

    /// Leave at another rate from now on.
    pub fn set_rate(&mut self, bytes_per_second: u32) {
        self.bytes_per_second = u64::from(bytes_per_second.max(1));
    }

    /// Nothing that waits is sent.
    pub fn clear(&mut self) {
        (self.waiting, self.again, self.bytes) = (VecDeque::new(), VecDeque::new(), 0);
    }

    /// How long what waits takes to leave.
    pub fn behind(&self) -> Duration {
        Duration::from_millis(self.bytes as u64 * 1_000 / self.bytes_per_second)
    }

    /// `packet` of `size` bytes waits for its turn.
    pub fn push(&mut self, size: usize, packet: T) {
        if self.bytes + size <= MOST {
            self.bytes += size;
            self.waiting.push_back((size, packet));
        }
    }

    /// The same for one that is sent `again`: it leaves before all that were not sent yet. Whoever misses it gives it up
    /// when a hundred newer ones have arrived, and a large picture has more than that.
    pub fn push_again(&mut self, size: usize, packet: T) {
        if self.bytes + size <= MOST {
            self.bytes += size;
            self.again.push_back((size, packet));
        }
    }

    /// Put what may leave `now` onto `out`. Returns when to call again, if something still waits.
    pub fn take(&mut self, now: Instant, out: &mut Vec<T>) -> Option<Instant> {
        while !(self.again.is_empty() && self.waiting.is_empty()) {
            let through = self.through.map_or(now, |through| through.max(now));
            if through > now + AHEAD {
                return Some(through - AHEAD);
            }
            if !self.again.is_empty() {
                self.careful = Some(now + CAREFUL_FOR);
            }
            let (size, packet) = self.again.pop_front().or_else(|| self.waiting.pop_front())?;
            self.bytes -= size;
            let careful = self.careful.is_some_and(|until| now < until);
            let rate = if careful { self.bytes_per_second.min(CAREFUL) } else { self.bytes_per_second };
            self.through = Some(through + Duration::from_nanos(size as u64 * 1_000_000_000 / rate));
            out.push(packet);
        }
        None
    }
}
