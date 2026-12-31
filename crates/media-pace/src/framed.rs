//! The datagrams of a WebRTC session over a TCP connection (task T363d): each has its length before it, two bytes, as
//! RFC 4571 says and ICE over TCP (RFC 6544) uses it.
//!
//! Owns: cutting what arrives into datagrams, and what waits to be sent. The stream does not block. What the connection
//! has no room for is lost, a whole datagram at a time, as it would be on UDP: a voice that is late is worth nothing.

use std::io::{self, ErrorKind, Read, Write};

/// The longest datagram taken: longer than any that str0m sends.
const LONGEST: usize = 2_048;
/// The bytes that may wait here for the connection. The system's own buffer comes on top.
const MOST: usize = 64 << 10;

/// Datagrams over `stream`, which must not block.
#[derive(Debug)]
pub struct Framed<S> {
    stream: S,
    /// What arrived and is not a whole datagram yet.
    arrived: Vec<u8>,
    waiting: Vec<u8>,
}

impl<S: Read + Write> Framed<S> {
    pub fn new(stream: S) -> Self {
        Self { stream, arrived: Vec::new(), waiting: Vec::new() }
    }

    pub fn stream(&self) -> &S {
        &self.stream
    }

    /// Hand every datagram that arrived to `take`, which says whether to go on, and at most about `most` bytes of them.
    /// Fails when the other end is gone or sends something else.
    pub fn receive(&mut self, most: usize, take: &mut dyn FnMut(&[u8]) -> bool) -> io::Result<()> {
        let mut buffer = [0_u8; 4_096];
        let mut read = 0;
        while read < most {
            match self.stream.read(&mut buffer) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(length) => {
                    read += length;
                    self.arrived.extend_from_slice(buffer.get(..length).unwrap_or_default());
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
            let mut rest = self.arrived.as_slice();
            while let Some((length, after)) = rest.split_first_chunk::<2>() {
                let length = usize::from(u16::from_be_bytes(*length));
                if length > LONGEST {
                    return Err(ErrorKind::InvalidData.into());
                }
                let Some((datagram, after)) = after.split_at_checked(length) else { break };
                if !take(datagram) {
                    return Err(ErrorKind::InvalidData.into());
                }
                rest = after;
            }
            let done = self.arrived.len() - rest.len();
            self.arrived.drain(..done);
        }
        Ok(())
    }

    /// Send `datagram`, unless too much waits already.
    pub fn send(&mut self, datagram: &[u8]) {
        let Ok(length) = u16::try_from(datagram.len()) else { return };
        if self.waiting.len() + 2 + datagram.len() <= MOST {
            self.waiting.extend_from_slice(&length.to_be_bytes());
            self.waiting.extend_from_slice(datagram);
        }
    }

    /// Give the connection what it has room for.
    pub fn flush(&mut self) -> io::Result<()> {
        let mut sent = 0;
        let end = loop {
            match self.waiting.get(sent..) {
                None | Some([]) => break Ok(()),
                Some(rest) => match self.stream.write(rest) {
                    Ok(0) => break Err(ErrorKind::WriteZero.into()),
                    Ok(length) => sent += length,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break Ok(()),
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(error) => break Err(error),
                },
            }
        };
        self.waiting.drain(..sent.min(self.waiting.len()));
        end
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A connection that gives `gives` in pieces of `step` bytes and has room for `room` bytes.
    struct Wire {
        gives: Vec<u8>,
        step: usize,
        room: usize,
        got: Vec<u8>,
    }

    impl Read for Wire {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            let length = self.step.min(self.gives.len()).min(into.len());
            if length == 0 {
                return Err(ErrorKind::WouldBlock.into());
            }
            into[..length].copy_from_slice(&self.gives[..length]);
            self.gives.drain(..length);
            Ok(length)
        }
    }

    impl Write for Wire {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let length = self.room.min(bytes.len());
            if length == 0 {
                return Err(ErrorKind::WouldBlock.into());
            }
            self.room -= length;
            self.got.extend_from_slice(&bytes[..length]);
            Ok(length)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn wire(gives: Vec<u8>, step: usize, room: usize) -> Framed<Wire> {
        Framed::new(Wire { gives, step, room, got: Vec::new() })
    }

    fn all(framed: &mut Framed<Wire>) -> (io::Result<()>, Vec<Vec<u8>>) {
        let mut got = Vec::new();
        let end = framed.receive(1 << 20, &mut |datagram| {
            got.push(datagram.to_vec());
            true
        });
        (end, got)
    }

    #[test]
    fn datagrams_come_out_as_they_went_in_however_the_connection_cuts_them() {
        let datagrams: Vec<Vec<u8>> = [1, 300, LONGEST, 2].iter().map(|length| vec![7; *length]).collect();
        let mut out = wire(Vec::new(), 1, usize::MAX);
        datagrams.iter().for_each(|datagram| out.send(datagram));
        out.flush().unwrap();
        for step in [1, 3, 4_096] {
            let (end, got) = all(&mut wire(out.stream.got.clone(), step, 0));
            end.unwrap();
            assert_eq!(got, datagrams, "{step} bytes at a time");
        }
    }

    #[test]
    fn a_connection_without_room_loses_whole_datagrams_and_not_more_waits_than_is_said() {
        let mut out = wire(Vec::new(), 1, 1_500);
        for mark in 0..200_u8 {
            out.send(&[mark; 1_000]);
            out.flush().unwrap();
        }
        assert!(out.waiting.len() <= MOST);
        out.stream.room = usize::MAX;
        out.flush().unwrap();
        let (end, got) = all(&mut wire(out.stream.got.clone(), 4_096, 0));
        end.unwrap();
        assert!(got.len() > 10 && got.len() < 200, "{}", got.len());
        assert!(got.iter().all(|datagram| datagram.len() == 1_000 && datagram.iter().all(|byte| byte == &datagram[0])));
    }

    #[test]
    fn whatever_else_arrives_ends_it() {
        assert_eq!(all(&mut wire(b"GET / HTTP/1.1\r\n".to_vec(), 4_096, 0)).0.unwrap_err().kind(), ErrorKind::InvalidData);
        let refused = wire(vec![0, 1, 9], 4_096, 0).receive(1 << 20, &mut |_| false);
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::InvalidData);
        // Half a datagram is waited for.
        let (end, got) = all(&mut wire(vec![0, 9, 1], 4_096, 0));
        end.unwrap();
        assert_eq!(got, Vec::<Vec<u8>>::new());
    }
}
