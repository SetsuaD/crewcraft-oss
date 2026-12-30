//! T579: what keeps the HTTPS client from reaching or waiting too far when somebody else chose the address: which addresses
//! are on the public internet, and one time for everything, the handshake included. How much of a page is read, and where a
//! redirect leads, is tested with the server's settings in `apps/crewcraft-server/tests/t579_link_previews.rs`.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crewcraft_https::{Client, Error, Roots, is_public};

#[test]
fn only_addresses_of_the_public_internet_are_public() {
    for public in [[8, 8, 8, 8], [100, 63, 0, 1], [100, 128, 0, 1], [172, 32, 0, 1], [198, 20, 0, 1]] {
        assert!(is_public(public.into()), "{public:?}");
    }
    let not = [
        [0, 0, 0, 0],
        [10, 0, 0, 1],
        [100, 64, 0, 1],
        [127, 0, 0, 1],
        [169, 254, 169, 254],
        [172, 16, 0, 1],
        [192, 0, 0, 8],
        [192, 0, 2, 1],
        [192, 168, 0, 1],
        [198, 18, 0, 1],
        [224, 0, 0, 1],
        [255, 255, 255, 255],
    ];
    for not in not {
        assert!(!is_public(not.into()), "{not:?}");
    }
    for public in ["2606:4700::1111", "::ffff:808:808", "64:ff9b::808:808"] {
        assert!(is_public(public.parse().unwrap()), "{public}");
    }
    let not = "::,::1,::7f00:1,::ffff:a00:1,64:ff9b::a00:1,64:ff9b:1::1,100::1,2001::1,2001:db8::1,2002:a00:1::1,3fff::1,fc00::1,fd12::1,fe80::1,fec0::1,ff02::1";
    for not in not.split(',') {
        assert!(!is_public(not.parse().unwrap()), "{not}");
    }
}

#[test]
fn a_server_that_answers_drop_by_drop_is_given_up_in_time() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        let _ = tcp.read(&mut [0u8; 4096]);
        // The start of a handshake record of 16 KiB, and then a byte at a time, each well before a single read gives up.
        let mut next = tcp.write_all(&[22, 3, 3, 0x40, 0]);
        while next.is_ok() {
            thread::sleep(Duration::from_millis(20));
            next = tcp.write_all(&[2]);
        }
    });
    let client = Client::new(&Roots::Public, None).unwrap().with_limits(Duration::from_secs(5), 1024);
    let (send, answer) = mpsc::channel();
    thread::spawn(move || send.send(client.page(&format!("https://127.0.0.1:{port}/"), true, Duration::from_millis(300))));
    assert_eq!(answer.recv_timeout(Duration::from_secs(20)).unwrap(), Err(Error::Timeout));
}
