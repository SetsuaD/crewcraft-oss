//! T504: `cargo xtask dist --signed-windows-client`. The MSI takes a signed client only when it is this build's
//! program with a signature added. The programs here are made-up PE headers, not real ones.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use xtask::authenticode::{check_signed, signature_start};
use xtask::dist;

const PE: usize = 0x80;
const CHECKSUM: usize = PE + 24 + 64;
const DIRECTORY: usize = PE + 24 + 112 + 32;

/// A 64-bit Windows program of `len` bytes, as far as this check reads one.
fn program(len: usize) -> Vec<u8> {
    let mut data: Vec<u8> = (0..len).map(|at| (at % 251) as u8).collect();
    data[..PE + 24 + 112 + 128].fill(0);
    data[..2].copy_from_slice(b"MZ");
    data[0x3c..0x40].copy_from_slice(&(PE as u32).to_le_bytes());
    data[PE..PE + 4].copy_from_slice(b"PE\0\0");
    data[PE + 24..PE + 26].copy_from_slice(&0x020b_u16.to_le_bytes());
    data[PE + 24 + 108..PE + 24 + 112].copy_from_slice(&16_u32.to_le_bytes());
    data
}

/// `built` as a signing tool leaves it: padded, with a certificate table, a new checksum and the table's place.
fn sign(built: &[u8], certificate: &[u8]) -> Vec<u8> {
    let mut data = built.to_vec();
    data.resize(built.len().next_multiple_of(8), 0);
    let offset = data.len();
    let mut entry = ((8 + certificate.len()) as u32).to_le_bytes().to_vec();
    entry.extend([0x00, 0x02, 0x02, 0x00]);
    entry.extend(certificate);
    entry.resize(entry.len().next_multiple_of(8), 0);
    data[CHECKSUM..CHECKSUM + 4].copy_from_slice(&0x1234_5678_u32.to_le_bytes());
    data[DIRECTORY..DIRECTORY + 4].copy_from_slice(&(offset as u32).to_le_bytes());
    data[DIRECTORY + 4..DIRECTORY + 8].copy_from_slice(&(entry.len() as u32).to_le_bytes());
    data.extend(entry);
    data
}

fn refused(built: &[u8], signed: &[u8]) -> String {
    check_signed(built, signed).unwrap_err().to_string()
}

#[test]
fn a_signature_is_the_only_difference_allowed() {
    // One length that needs padding before the certificate table and one that does not.
    for len in [1001, 1008] {
        let built = program(len);
        let signed = sign(&built, b"a certificate");
        check_signed(&built, &signed).unwrap();
        assert!(signature_start(&signed).unwrap() >= built.len());

        for at in [2, PE + 30, CHECKSUM - 1, CHECKSUM + 4, DIRECTORY - 1, DIRECTORY + 8, len - 1] {
            let mut other = signed.clone();
            other[at] ^= 1;
            assert!(check_signed(&built, &other).is_err(), "byte {at} changed");
        }
        // Another build of the same size, and one that is longer.
        let mut newer = built.clone();
        newer[len - 5] ^= 1;
        assert!(refused(&built, &sign(&newer, b"a certificate")).contains("not the program this commit builds"));
        assert!(refused(&built, &sign(&program(len + 8), b"a certificate")).contains("not the program this commit builds"));
    }
    // The same program with nothing but zeros added at its end is still another file.
    let mut longer = program(1001);
    longer.resize(1001 + 16, 0);
    assert!(refused(&program(1001), &sign(&longer, b"a certificate")).contains("not the program this commit builds"));
    let mut hidden = sign(&program(1001), b"a certificate");
    hidden[1003] = 7;
    assert!(check_signed(&program(1001), &hidden).is_err(), "data in the padding");
}

#[test]
fn a_missing_or_damaged_signature_is_refused() {
    let built = program(1000);
    let signed = sign(&built, b"a certificate");
    assert!(refused(&built, &built).contains("no signature"));
    assert!(refused(&signed, &signed).contains("already signed"));
    assert!(refused(&built, b"MZ but nothing else").contains("not a 64-bit Windows program"));
    let mut longer = signed.clone();
    longer.extend(b"something after the signature");
    assert!(refused(&built, &longer).contains("something follows it"));
    // Cut short anywhere, or with any header byte at its extremes, it is refused or accepted, never a crash.
    for end in 0..signed.len() {
        assert!(check_signed(&built, &signed[..end]).is_err(), "cut at {end}");
    }
    for at in (0..DIRECTORY + 8).chain(built.len()..built.len() + 8) {
        for value in [0, 0xff] {
            let mut other = signed.clone();
            other[at] = value;
            let _ = check_signed(&built, &other);
            let _ = check_signed(&other, &signed);
        }
    }
}

#[test]
fn the_option_goes_with_the_windows_target() {
    let parse = |args: &[&str]| dist::parse_args(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>());
    let options = parse(&["--out", "dist", "--target", "windows-x86_64", "--signed-windows-client", "signed.exe"]).unwrap();
    assert_eq!(options.signed_windows_client, Some(PathBuf::from("signed.exe")));
    assert!(parse(&["--out", "dist", "--target", "linux-x86_64", "--signed-windows-client", "signed.exe"]).is_err());
}
