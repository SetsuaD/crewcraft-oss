//! `cargo xtask dist` refuses a toolchain or rustc flag that could compile in curve25519-dalek's AVX-512 backend
//! (RUSTSEC-2026-0620). deny.toml accepts that advisory for curve25519-dalek 4.1.3 only because release builds use a
//! stable rustc and none of those flags; this check is what keeps that true.
#![allow(clippy::unwrap_used, clippy::panic)]

use xtask::dist::check_release_toolchain;

fn rustc_vv(release: &str) -> String {
    format!("rustc {release} (17067e9ac 2026-11-26)\nbinary: rustc\nhost: x86_64-unknown-linux-gnu\nrelease: {release}\nLLVM version: 21.1.2\n")
}

#[test]
fn a_stable_rustc_with_the_release_flags_is_accepted() {
    let flags = "--remap-path-prefix=/w=/crewcraft\u{1f}--remap-path-prefix=/usr/local/cargo=/cargo";
    check_release_toolchain(&rustc_vv("1.99.0"), flags).unwrap();
    check_release_toolchain(&rustc_vv("1.95.0"), "").unwrap();
}

#[test]
fn nightly_and_beta_compilers_are_refused() {
    for release in ["1.100.0-nightly", "1.100.0-beta.3", "1.100.0-dev"] {
        let err = check_release_toolchain(&rustc_vv(release), "").unwrap_err().to_string();
        assert!(err.contains("stable rustc") && err.contains(release), "{release}: {err}");
    }
}

#[test]
fn flags_that_select_the_avx512_backend_are_refused() {
    for flag in [
        "-Ctarget-cpu=native",
        "-C target-cpu=native",
        "-Ctarget-feature=+avx512ifma,+avx512vl",
        "--cfg=curve25519_dalek_backend=\"avx512\"",
        "--cfg curve25519_dalek_backend=\"serial\"",
    ] {
        let flags = format!("--remap-path-prefix=/w=/crewcraft\u{1f}{flag}");
        let err = check_release_toolchain(&rustc_vv("1.99.0"), &flags).unwrap_err().to_string();
        assert!(err.contains("RUSTSEC-2026-0620"), "{flag}: {err}");
    }
}

#[test]
fn unreadable_rustc_output_is_refused() {
    assert!(check_release_toolchain("rustc 1.99.0\n", "").is_err());
}
