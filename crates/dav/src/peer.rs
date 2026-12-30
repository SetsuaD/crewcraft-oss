//! Whose program is at the other end of a connection of this computer.
//!
//! The secret in the address keeps other accounts out only while they cannot read it, and systems show it: Linux lists the
//! words that every program was started with, macOS the address of every folder that is mounted. So where the system says it, a
//! connection is served only when the same person's program made it. Windows shows neither to other accounts.

#[cfg(any(target_os = "linux", test))]
use std::net::SocketAddr;
use std::net::TcpStream;

/// Whether the program that made `stream` is one of the person this program runs for.
#[cfg(target_os = "linux")]
pub(crate) fn is_ours(stream: &TcpStream) -> bool {
    let (Ok(here), Ok(there)) = (stream.local_addr(), stream.peer_addr()) else { return false };
    // A program that speaks IPv6 as well may be in the other list.
    let table = ["/proc/net/tcp", "/proc/net/tcp6"].map(|list| std::fs::read_to_string(list).unwrap_or_default()).concat();
    is_same_owner(&table, here, there)
}

/// As above. macOS tells a person of the connections of their own programs only.
#[cfg(target_os = "macos")]
pub(crate) fn is_ours(stream: &TcpStream) -> bool {
    let (Ok(here), Ok(there)) = (stream.local_addr(), stream.peer_addr()) else { return false };
    let list = std::process::Command::new("/usr/sbin/lsof").args(["-nP", &format!("-iTCP:{}", there.port()), "-Fn"]).output();
    list.is_ok_and(|list| String::from_utf8_lossy(&list.stdout).lines().any(|line| line == format!("n{there}->{here}")))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn is_ours(_: &TcpStream) -> bool {
    true
}

/// Whether Linux's list of connections, `table`, has both ends of the one between `here` and `there`, for one person.
#[cfg(any(target_os = "linux", test))]
fn is_same_owner(table: &str, here: SocketAddr, there: SocketAddr) -> bool {
    let SocketAddr::V4(_) = here else { return false };
    let shown = |at: SocketAddr| match at {
        SocketAddr::V4(at) => format!("{:08X}:{:04X}", u32::from_ne_bytes(at.ip().octets()), at.port()),
        SocketAddr::V6(at) => at.to_string(),
    };
    let (here, there) = (shown(here), shown(there));
    let owner = |from: &str, to: &str| {
        table.lines().find_map(|line| {
            let mut words = line.split_whitespace().skip(1);
            let is_it = words.next()?.ends_with(from) && words.next()?.ends_with(to);
            words.nth(4).filter(|_| is_it)
        })
    };
    let made_by = owner(&there, &here);
    made_by.is_some() && made_by == owner(&here, &there)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_persons_programs_are_served() {
        let at = |port: u16| SocketAddr::from(([127, 0, 0, 1], port));
        let local = format!("{:08X}", u32::from_ne_bytes([127, 0, 0, 1]));
        let row = |from: u16, to: u16, uid: u32| {
            format!("   0: {local}:{from:04X} {local}:{to:04X} 01 00000000:00000000 00:00000000 00000000  {uid}        0 1 1 0\n")
        };
        let table = format!(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n{}{}{}{}{}",
            row(8000, 5001, 1000),
            row(5001, 8000, 1000),
            row(8000, 5002, 1000),
            row(5002, 8000, 1001),
            row(8000, 5003, 1000),
        );
        let served = [5001, 5002, 5003].map(|port| is_same_owner(&table, at(8000), at(port)));
        assert_eq!(served, [true, false, false]);
        let mapped = table.replace(&local, &format!("0000000000000000FFFF0000{local}"));
        assert!(is_same_owner(&mapped, at(8000), at(5001)) && !is_same_owner(&mapped, at(8000), at(5002)));
    }
}
