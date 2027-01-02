//! Who may hold a listener's places. A connection first gets a waiting place, for as long as its handshake takes. It
//! gets one of the admitted places only when its handler calls [`Place::claim`], after the peer has proven who it is.
//! So peers that never finish a handshake cannot use up the admitted places, and they cannot fill the waiting room
//! either: when it is full, a newcomer takes the place of the oldest waiting connection of the busiest address.
//!
//! Owns: the two limits, and a second handle on each waiting socket to close it with. Called by: the chat server's
//! staff listener and the media server's control listener.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv6Addr, Shutdown, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The places of one listener.
#[derive(Debug, Clone)]
pub struct Places(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    admitted_limit: usize,
    /// Of these, how many one address may hold.
    share: usize,
    waiting_limit: usize,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    next: u64,
    /// How many each address holds.
    admitted: BTreeMap<IpAddr, usize>,
    /// Connections that lost their waiting place and whose handler has not ended yet.
    leaving: usize,
    /// By order of arrival.
    waiting: BTreeMap<u64, Waiting>,
}

#[derive(Debug)]
struct Waiting {
    source: IpAddr,
    socket: TcpStream,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Places {
    /// `admitted` places for peers that proved who they are, and `waiting` for peers that have not yet.
    pub fn new(admitted: usize, waiting: usize) -> Self {
        Self::shared(admitted, admitted, waiting)
    }

    /// As `new`, and one address holds at most `share` of the admitted places.
    pub fn shared(admitted: usize, share: usize, waiting: usize) -> Self {
        Self(Arc::new(Shared { admitted_limit: admitted, share, waiting_limit: waiting.max(1), state: Mutex::new(State::default()) }))
    }

    /// A waiting place for a new connection. When all are taken, the oldest waiting connection of the address that
    /// holds the most is closed to make room. `None` when the connection should be dropped: its socket is already
    /// gone, or as many handlers as there are waiting places are still ending.
    pub fn enter(&self, socket: &TcpStream) -> Option<Place> {
        let source = network(socket.peer_addr().ok()?.ip());
        let socket = socket.try_clone().ok()?;
        let mut state = self.0.state();
        if state.waiting.len() >= self.0.waiting_limit {
            if state.leaving >= self.0.waiting_limit {
                return None;
            }
            let oldest = crowded(state.waiting.iter().map(|(&id, waiting)| (id, waiting.source)), source)?;
            let removed = state.waiting.remove(&oldest)?;
            // Its handler sees the end of the stream and stops.
            let _ = removed.socket.shutdown(Shutdown::Both);
            state.leaving += 1;
        }
        let id = state.next;
        state.next += 1;
        state.waiting.insert(id, Waiting { source, socket });
        drop(state);
        Some(Place { shared: Arc::clone(&self.0), id, source, admitted: false })
    }
}

/// The oldest waiting connection of the address with the most of them, the newcomer from `source` counted too.
/// `waiting` is in order of arrival.
fn crowded(waiting: impl Iterator<Item = (u64, IpAddr)> + Clone, source: IpAddr) -> Option<u64> {
    let mut held = BTreeMap::from([(source, 1usize)]);
    for (_, address) in waiting.clone() {
        *held.entry(address).or_insert(0) += 1;
    }
    let mut chosen = None;
    let mut most = 0;
    for (id, address) in waiting {
        let count = held.get(&address).copied().unwrap_or(0);
        if count > most {
            (chosen, most) = (Some(id), count);
        }
    }
    chosen
}

/// The address a peer's connections are counted under: its IPv4 address, or its IPv6 /64, which one host can use all of.
fn network(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V4(address) => IpAddr::V4(address),
        IpAddr::V6(address) => IpAddr::V6(Ipv6Addr::from_bits(address.to_bits() & !u128::from(u64::MAX))),
    }
}

/// One connection's place, given back when dropped. Keep it for as long as the connection is handled.
#[derive(Debug)]
pub struct Place {
    shared: Arc<Shared>,
    id: u64,
    source: IpAddr,
    admitted: bool,
}

impl Place {
    /// Take an admitted place, once the peer has proven who it is. From then on no newcomer can take it. `false` when
    /// all are taken, or its address has its share, or this connection already lost its waiting place: close the
    /// connection without an answer.
    pub fn claim(&mut self) -> bool {
        if self.admitted {
            return true;
        }
        let mut state = self.shared.state();
        let held = state.admitted.get(&self.source).copied().unwrap_or(0);
        let all: usize = state.admitted.values().sum();
        if all >= self.shared.admitted_limit || held >= self.shared.share || state.waiting.remove(&self.id).is_none() {
            return false;
        }
        state.admitted.insert(self.source, held + 1);
        self.admitted = true;
        true
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        if self.admitted {
            match state.admitted.get_mut(&self.source) {
                Some(held) if *held > 1 => *held -= 1,
                _ => _ = state.admitted.remove(&self.source),
            }
        } else if state.waiting.remove(&self.id).is_none() {
            state.leaving -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_busiest_address_makes_room() {
        let one = IpAddr::from([192, 0, 2, 1]);
        let two = IpAddr::from([192, 0, 2, 2]);
        let three = IpAddr::from([192, 0, 2, 3]);
        let chosen = |waiting: &[IpAddr], source| crowded((0u64..).zip(waiting.iter().copied()), source);
        assert_eq!(chosen(&[two, one, one, three], two), Some(0), "a tie goes to the oldest");
        assert_eq!(chosen(&[two, one, one, three], three), Some(1), "one has the most, so its oldest goes");
        assert_eq!(chosen(&[two, one, three], three), Some(2), "a second connection from the same address replaces its first");
        assert_eq!(chosen(&[], one), None);
    }

    #[test]
    fn one_ipv6_host_counts_as_one_address() {
        let at = |text: &str| network(text.parse().unwrap_or(IpAddr::from([0, 0, 0, 0])));
        assert_eq!(at("2001:db8:0:1::5"), at("2001:db8:0:1:ffff::9"));
        assert_ne!(at("2001:db8:0:1::5"), at("2001:db8:0:2::5"));
        assert_eq!(at("::ffff:192.0.2.7"), at("192.0.2.7"));
    }
}
