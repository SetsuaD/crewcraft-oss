//! Who keeps a listener's place: only a peer that proved who it is, and only as many as there are places.
#![allow(clippy::unwrap_used)]

use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use crewcraft_tls::places::Places;

/// Both ends of a loopback connection: the client's, then the server's.
fn pair(listener: &TcpListener) -> (TcpStream, TcpStream) {
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    (client, listener.accept().unwrap().0)
}

#[test]
fn a_newcomer_takes_a_waiting_place_but_never_an_admitted_one() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let places = Places::new(1, 2);
    let (_one, one) = pair(&listener);
    let mut staff = places.enter(&one).unwrap();
    assert!(staff.claim());

    let (mut first_client, first) = pair(&listener);
    let mut oldest = places.enter(&first).unwrap();
    let (_second_client, second) = pair(&listener);
    let mut second = places.enter(&second).unwrap();
    let (_third_client, third) = pair(&listener);
    let third = places.enter(&third).unwrap();
    assert_eq!(first_client.read(&mut [0; 1]).unwrap(), 0, "the oldest waiting connection was closed");
    assert!(!oldest.claim(), "it cannot be admitted any more");
    assert!(staff.claim(), "the admitted one keeps its place");

    // The one admitted place is taken until its holder ends.
    assert!(!second.claim());
    drop(staff);
    assert!(second.claim());
    drop((oldest, second, third));

    // Every place came back.
    let (_client, server) = pair(&listener);
    assert!(places.enter(&server).unwrap().claim());
}

#[test]
fn handlers_that_have_not_ended_are_bounded_too() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let places = Places::new(1, 2);
    let sockets: Vec<_> = (0..5).map(|_| pair(&listener)).collect();
    let mut held: Vec<_> = sockets.iter().map(|(_, server)| places.enter(server)).collect();
    assert_eq!(held.iter().filter(|place| place.is_some()).count(), 4, "two waiting, two ending, and no more");
    held.remove(0);
    assert!(places.enter(&sockets[4].1).is_some(), "one handler ended");
}
