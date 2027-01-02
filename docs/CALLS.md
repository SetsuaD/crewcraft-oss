# Calls (design, task T360)

REQUIREMENTS.md section 2.5 says what calls must do: calls in any room, end-to-end encryption by default, call history
and missed calls, liveness, guest meetings, staff-only meetings, a calendar and a relay for networks that allow only
TCP 443. SPEC.md adds that removed means removed (short-lived media credentials and a server-side enforcement point)
and that everything, the media server included, is Rust. This is the plan for building it. Each part below lands as
its own test-defined task; the parts that need a dependency decision say so, and NON-RUST-DEPENDENCIES.md gets its row
in the same change.

## The shape

Two servers, two jobs:

- The **chat server** (what exists) is the control plane. It owns call records, who may join, the call's history
  lines, liveness, ringing, and the per-call keys' distribution. Everything goes over the signed-in device connection,
  so the device rule of SECURITY-DESIGN.md applies unchanged.
- A new **media server** (`apps/crewcraft-media`) forwards media and nothing else: a selective forwarding unit (SFU).
  It never sees plaintext media (end-to-end encryption, below), never decides who may join (it checks a credential the
  chat server issued), and drops a participant the moment the chat server says so. It can run on the same host as the
  chat server or on its own.

WebRTC is the transport, so browser guests (guest meetings) and native clients use one protocol. The media server is
built on **str0m**, a Sans-I/O WebRTC implementation in Rust (MIT OR Apache-2.0): it has no threads or sockets of its
own, so the server owns its sockets and timers and every part can be tested in memory, two peers and the SFU in one
process. Native clients use str0m too.

## Call records and liveness (T360a, chat server only)

- New requests on the device connection, behind a handshake feature bit `FEATURE_CALLS`: `CallStart { room, video }`,
  `CallJoin { call }`, `CallHeartbeat { call }`, `CallLeave { call }`. A room has at most one open call; starting one
  while another is open joins it instead.
- Journal records for start, join, leave and end, so a restart keeps open calls and history. The room gets system
  lines "started a call" and "call ended" with the duration and participants.
- Liveness exactly as REQUIREMENTS 2.5 says: a heartbeat every 20 seconds; a call with no heartbeat for 75 seconds is
  closed at its last heartbeat. A heartbeat refused because the person is no longer a member, or the call ended, tells
  the client to leave and why.
- The Calls page (task T480) lists the calls a person was in, those that go on in their rooms and those they missed,
  newest first, 32 at a time (`ListCalls`; `crates/proto/src/call_history.rs`). A call is listed only for people who are
  in its room now.
- Missed calls: a call in one of my rooms that someone else started, that ended, that I never joined, and that started
  after I joined the room, dated by when it ended. Archive rooms (docs/IMPORT.md) never have calls.
- Pushes `CallStarted`, `CallChanged` (who is in it) and `CallEnded` after `Sync`, so clients ring and show "call in
  progress, join".

This part needs no media and no new dependency, and it can ship (with ringing and history) before media works.

## Admission: removed means removed (T360b)

- `CallJoin` answers with a **media credential**: the call id, the person and device, the media server's address and
  an expiry of 60 seconds, signed by the chat server (Ed25519, a key the media server is configured to trust). The
  media server accepts a WebRTC session only with a valid, unexpired credential, and only once per credential.
- The chat server keeps a control connection to each media server (mutual TLS, the same CA as devices). When a person
  leaves the room, is removed, loses the authorizer's permission (T611j) or the call ends, the chat server tells the
  media server to drop that participant, and the media server does so at once. A participant whose heartbeat stops is
  dropped when the call closes them.

**Built (T360b2).** With a media server set (`DurableServer::set_media`), a client that agreed to `FEATURE_MEDIA` gets
a media frame after every successful `CallStart` and `CallJoin`: the media server's address and a credential for its
own device, issued only to a room member who is in the open call. Every way out of a call (leaving, removal from the
room, a stopped heartbeat, withdrawn access through `drop_from_calls`) becomes a `DropPerson` event and every end an
`EndCall` event, which the server binary sends to the media server over the control connection (the next task).

## End-to-end encryption (T360c, T360d)

Hop-by-hop, WebRTC already encrypts (DTLS-SRTP) between each client and the media server. End-to-end, each media frame
is also encrypted with **SFrame** (RFC 9605, a Proposed Standard since August 2024), designed for exactly this: the
SFU can read the RTP headers and feedback it needs but not the media.

- T360c, an `sframe` crate: the RFC's frame format (key id and counter in an authenticated header) and its AEAD cipher
  suites, with the RFC's test vectors as the test. AES-GCM through `ring`, which the TLS stack already brings (no new
  native code).
- T360d, keys. Each participant makes a random **sender key** per call and sends it to each other admitted
  participant through the chat server, sealed to a key that participant's device makes for its calls and publishes there
  (X25519 with `curve25519-dalek`, HKDF and AES-GCM with `ring`; `crates/sframe/src/seal.rs`). The chat server relays sealed keys and can read none of them. When
  anyone leaves or is removed, everyone makes a new sender key (a new key id) and the departed device never receives
  it: removed means removed for the media too. In-call chat uses the same keys.
- The client shows that a call is end-to-end encrypted, and that recording or transcription, when they come, need a
  visible opt-in for that call (REQUIREMENTS 2.5).

A group key agreement (MLS) can replace the sender keys later without touching SFrame: RFC 9605 keeps key management
apart from media encryption.

## The media server's crypto (decided 2026-11-26)

str0m's crypto is pluggable, but none of its ready-made backends is free of C today: even its `rust-crypto` backend
compiles AWS-LC, because the DTLS library it uses (`dimpl`) makes its certificates through `rcgen` with AWS-LC. So
CrewCraft writes **its own str0m crypto provider in pure Rust**: str0m without a default backend, `dimpl` in its
RustCrypto mode for DTLS, RustCrypto for SRTP (AES-GCM, AES-CTR with HMAC-SHA1) and the hashes, and the DTLS
certificate made with RustCrypto (P-256 and `x509-cert`) instead of `rcgen`. A probe build of that combination has no
AWS-LC, `cc`, `cmake` or `ring` in its tree. The provider is a crate of its own (`crates/media-crypto`), tested against
str0m's interface in memory (two peers completing DTLS and exchanging SRTP) before the media server uses it.

**Control channel: rustls + ring, decided by the project lead 2026-11-26; the media path stays pure Rust; revisit if
an audited pure-Rust rustls provider appears.** The chat server's control connection to the media server (mutual
TLS, "Admission" above) uses the same audited TLS stack as the chat server, `crewcraft-tls` (rustls with ring). So
the media server is two crates: `apps/crewcraft-media`, the media path (admission, forwarding, the serving loop), still
pure Rust and checked by `tools/rust-only.sh`; and `apps/crewcraft-media-server`, the binary, which adds the control
listener and links ring. The owner may overrule this.

**Built (T362a).** `crates/media-crypto` is that provider: `crewcraft_media_crypto::provider()` is handed to
`RtcConfig::set_crypto_provider`. Its tests check the SRTP ciphers and hashes against published vectors (RFC 3711 B.2,
FIPS-197, the GCM test cases, RFC 2202), the certificate (self-signed P-256, its PKCS#8 key loads, fresh each time),
DTLS 1.2, 1.3 and either-version handshakes between two of its own peers (same SRTP keys, each sees the other's
certificate, data both ways), and two str0m peers with no backend of str0m's own connecting over an in-memory network
and carrying an audio stream that never crosses it in the clear. The gate (`tools/rust-only.sh`) fails if the crate's
dependency tree ever gains C, assembly or a native crypto library.

**Built (T363a).** `apps/crewcraft-media` holds the media server's core, Sans-I/O like str0m: the caller owns the
UDP socket and the clock. A participant joins with its offer and a media credential, checked against the chat
server's trusted key (expired, replayed, for another call or another media server, or forged: refused; a bad offer
uses nothing up). The server answers with ICE lite on its one address, Opus only for now. Each participant's offer has
one audio section it sends and some it only receives; the server gives each receiving section to another participant
of the same call, so a new participant is forwarded without renegotiation, and forwards each frame's bytes unchanged,
never to another call. Dropping a participant (`drop_person`, `end_call`, or its connection going) stops its media at
once and closes its session. `crewcraft-media-auth` now signs and checks with `ed25519-dalek` instead of `ring`, so the
media server, its credentials and its crypto are all pure Rust (`tools/rust-only.sh`). The test runs three str0m
clients against the server in memory. Still to come: the binary (socket loop, configuration, the signalling intake
that brings offers and credentials), the chat server's control connection that calls `drop_person` and `end_call`,
`CallJoin` issuing credentials (T360b2), video and keyframe requests, and telling clients who is in which section.

**Built (T363b).** The binary (now `crewcraft-media-server <media.toml>`, see T360b3) reads its settings in the strict TOML subset (server
name, listen address, public address for the ICE candidate, the chat server's key file and a call size cap) and the
key, a file next to it that must be owner-only like the server's other keys. One UDP socket drives the core: requests
in, datagrams in, str0m's timeouts, datagrams out. Ctrl+C or SIGTERM closes every session, sends the goodbyes and
exits. Requests come through `crewcraft_media::intake`: an in-process seam (`Intake`, with a channel `Handle`) that
the chat server's control connection will implement; until it does, the binary admits no one. The test runs the loop
on loopback UDP with two str0m clients.

**Built (T360b3).** The control connection. The media server's `media.toml` gains an optional `[control]` section (a
TCP listen address, its certificate and owner-only key, and the only CA a chat server's client certificate may chain
to); the chat server's own `media.toml` in its data directory names the media server (its name, the UDP address clients
are told, its control address), the chat server's media key (made at the first start, owner-only, with `media.key.pub`
for the media server's `chat-server-key`), the CA the media server's certificate must chain to, and the chat server's
client certificate and owner-only key. A thread beside the chat server's listener sweeps the calls every 50 ms (a
stopped heartbeat drops someone without waiting for traffic), takes the `DropPerson` and `EndCall` events and sends each
over mutual TLS until the media server acknowledges it (`crewcraft_proto::media_control`); a broken connection is made
again and the unacknowledged events sent again, which is safe because both are idempotent. The test runs both servers
on loopback with two str0m clients over real UDP: removing one from the room closes their media session at once, the
end of the call closes everyone, and a certificate from another CA cannot drop anyone. Only a peer with a certificate
from the chat server's CA uses up one of the four control places; unfinished handshakes have places of their own. Joins still have no network
intake: how a client's offer reaches the media server (through the chat server, or straight to the media server) is
the next decision.

**Built (T360b4).** Withdrawn access takes the person out of the call too: when the authorizer's re-check (T611j)
refuses someone and their session ends, the server calls `drop_from_calls` for them, so the media server drops them at
once (`DeviceAuth::revoked`). An ordinary end (signing out, an expired certificate) leaves calls to the heartbeat.

**Built (T360b5).** `crewcraft-server media-link-cert <data-directory> <media-server-name> <media-output-directory>`
issues the control link's certificates instead of an operator making them: a new link CA of their own for each issue
(made with `crewcraft-pki`, its key thrown away), the media server's certificate and the chat server's client
certificate, each good for 30 days, written owner-only under the names both `media.toml`s use. It does not use the chat
server's device CA, because every enrolled device holds a client certificate from it and must not reach the control
port. To rotate, run it again (it replaces the files), copy the media server's three files across and restart both;
until both have the new files the link refuses to connect and the chat server keeps its events waiting.
Operator-supplied PEM files still work. `crewcraft-server health` says so when either certificate ends within 7 days
(task T491, [SERVER.md](SERVER.md) section 5).

**Built (T360b6).** The join path. A participant sends `CallOffer` (request 31, with `FEATURE_MEDIA`): the room, the call,
the credential from `CallStart` or `CallJoin` and its WebRTC offer, over its existing device connection. The chat server
checks under the room lock that the person is a member who is in the open call (a non-member's offer never leaves the
chat server), then, with no lock held, relays it over the control link (`Join`) and waits for the media server's
`JoinAnswer` or `JoinRefused`. The client gets `Ok` and an answer frame (tag 140), or an `Error` saying why (the media
server refused the credential or the offer, the call is full, or the media server cannot be reached). A join is never
sent twice: its credential admits once. client-core reports the credential (`ClientEvent::Media`) and the answer
(`ClientEvent::Answer`). The app's call stage and audio devices are not wired yet (they wait on the audio input and
output decision).

**Built (T363c).** Video through the media server, VP8. The convention, for everybody who makes an offer: of the video
sections a participant sends, the first is the camera and the second the screen share; of the video sections it only
receives, the last is for a screen share and the others are for cameras. The server forwards each camera to a camera
section and each screen share to the screen section of everyone else in the call, byte for byte: it cannot read the frames.
One screen share is shown at a time; a second one waits until the first ends. Video starts at a keyframe, and the server
cannot see which frames are one, so it asks the sender for one when somebody connected is given a section and when they
ask themselves (PLI or FIR), at most twice a second for each camera or share, so that nobody can make another person's
camera send nothing else. What the server does for a slow connection is below (T463).

**Built (T457).** The app's side of it, in `crates/call-media`: a session offers a camera and a screen share to send, and
takes eight cameras and one screen share. Encoded VP8 frames go in and come out; the camera and the codec are T458's, and the pictures in the
window come next.

- **Keys.** Each picture is a stream of its own under the person's sender key. Its SFrame key id is the sender key's id
  plus 2^32 for the camera and 2 times 2^32 for the screen share, and the voice keeps the plain id. SFrame derives a key and a
  nonce from the key id, so no counter is ever used twice under one key, and a gap in a picture is no gap in the voice.
  Whoever opens a frame knows from its key whose it is and which picture, so the server announces nothing and cannot
  pass a screen share off as a camera.
- **What of a frame can be read (T370m).** The whole VP8 frame is encrypted, and before it stands a readable beginning: 10
  bytes for a keyframe (three zeros, then the start code and size as VP8 has them) and one byte, 1, for any other. A
  browser looks there for keyframes before it hands a frame to the code that decrypts it, and one who came late would never
  see a picture if it found none. The encryption vouches for the beginning. So the media server and the network can tell
  which frames are keyframes and how large the picture is, which the size of the packets shows roughly anyway. Apps from
  before this do not see the pictures of later ones, nor the other way round; everybody hears everybody.
- **Gaps.** A frame builds on the one before. The counters show when one is missing, and then nothing is handed to the
  decoder until a keyframe is here, which is asked for every half second. A frame that was already there is never shown
  again.
- **The end of a picture** is a frame with nothing in it. Without one it is over after five seconds, so whoever shows a
  picture that does not change still sends a frame each second.
- **Sections.** Every app offers both pictures and few people show them, so the media server now gives a section only to a
  picture something comes from, and takes it back after three seconds of nothing. The one place for a screen share goes
  to whoever shares, not to whoever joined first.

**Guest offers and removal acknowledgements.** The chat relay keeps the guest proof until dispatch and verifies
current admission before it issues a media credential. It checks the live link and call again before it returns
an answer. The media peer acknowledges a removal once its serving loop has applied it. If the control connection
breaks, the chat relay retries outstanding removals and waits for acknowledgements before forwarding a guest offer.
A complete control-link outage can delay removal of an existing media session. The reconnect guarantee applies to
the running chat relay with the updated media peer.

## Audio (T360e) and video (T360f): decisions first

These need native code or young crates; each is decided when its task starts and recorded in NON-RUST-DEPENDENCIES.md.

- **Opus audio (decided 2026-11-26, crate chosen 2026-11-26).** A pure-Rust Opus crate: the one that passes the
  official Opus conformance vectors and encodes in real time on the smallest target (a phone). libopus through `cc` is
  only the fallback. **The vectors chose `opus-pure`**; the results are in "Opus: the crate, chosen by the conformance
  vectors" below. Real time on a phone is still proved in T360e's own test.
- **Audio input and output.** `cpal` is the usual Rust audio library; on Linux it needs the ALSA development files at
  build time (`alsa-sys` through `pkg-config`), even with PipeWire or PulseAudio. Windows (WASAPI), macOS and iOS
  (CoreAudio) and Android (AAudio) are reached through system bindings. The Linux row is the decision.
- **Video (decided 2026-12-26: VP8 for every call).** The media server forwards one codec, every browser has VP8 in
  WebRTC, and there is now a real-time encoder and a decoder for it in Rust alone (`vp8-encoder` and `vp8-decoder`, MIT
  or Apache-2.0 with a BSD-3-Clause part). `kessel-video`, by the same authors, has both and reaches cameras and screens
  through each operating system's own interfaces, with no C compiled. This replaces the first proposal, AV1 for native
  calls with a second codec for browsers: its Rust decoder compiles assembly, and a call would have needed both.
  `craft-video` in `storytold/craft-libs` has a VP8 decoder too, but its encoder writes keyframes only.

## Opus: the crate, chosen by the conformance vectors (T360e)

**Decision: `opus-pure` 0.2.5** (BSD-3-Clause, no dependencies, no build script, no C). It is one of the two
candidates that pass all 12 RFC 8251 test vectors on both checks, and the only one of those two that is also fast and
actively maintained. `ruopus` passes too, but decodes at about 4 times real time and encodes at about 8 times on a
server core (not measured on a phone), which leaves a phone little headroom when a call decodes one stream per
participant. libopus is not needed.

The test is the one libopus runs on itself (`tests/run_vectors.sh`): decode each vector to 48 kHz once as mono and once
as stereo, and

- **final range:** after every packet the decoder's range-coder state must equal the encoder's, stored next to the
  packet in the `.bit` file (checked on every packet, including the first, which `opus_demo` skips);
- **opus_compare:** the output must score at least 0 on libopus's quality metric against `testvectorNN.dec` or
  `testvectorNNm.dec` (`-s` for the stereo output), with a Rust port of libopus's `opus_compare.c` (BSD license, the
  algorithm ported, nothing vendored). Float output becomes 16-bit samples as libopus's `FLOAT2INT16` does.

A vector passes a check only when the mono and the stereo decode both pass it. As a check on the port, libopus 1.5.2's
own `opus_compare.c`, compiled on the side, scored all 120 decodes below against both references and agreed with
the port on all 240 verdicts and on every error value to six decimals.

| Crate | License | Final range | opus_compare | Encode, complexity 10 | Encode, complexity 5 | Decode | `unsafe` sites | Maintenance (2026-11-26) |
|---|---|---|---|---|---|---|---|---|
| **opus-pure** 0.2.5 | BSD-3-Clause | **12/12** | **12/12** | 324 µs/frame (62x) | 268 µs/frame (75x) | 258x | 132 | released 2026-11-23; 29 commits in 90 days, 3 contributors |
| ruopus 0.1.2 | MIT | **12/12** | **12/12** | 2500 µs/frame (8x) | 2516 µs/frame (8x) | 4x | 39 | released 2026-07-01; no commits since 2026-07-07, 1 contributor |
| opus-rs 0.1.42 | BSD-3-Clause | 12/12 | 11/12 | 400 µs/frame (50x) | 302 µs/frame (66x) | 225x | 251 | released 2026-11-10; 100+ commits in 90 days, 11 contributors |
| rusty-opus 1.2.1 | BSD-3-Clause | 12/12 | 6/12 | 286 µs/frame (70x) | 248 µs/frame (81x) | 220x | 187 | released 2026-11-23; 98 commits in 90 days, 5 contributors |
| mousiki 0.2.1 | MIT | 4/12 | 0/12 | 476 µs/frame (42x) | 349 µs/frame (57x) | 210x | 29 | released 2026-03-26; its repository is no longer public |

- **Failures.** `opus-rs` fails vector 07 (mono and stereo) and only just passes 08 and 09 (scores 7 and 12 of 100);
  its range coder is right, so the error is in the synthesis. `rusty-opus` decodes stereo correctly but fails the mono
  output of vectors 02, 04, 07, 08, 09 and 10. `mousiki` loses the range state on 8 vectors and fails the quality
  metric on all 12, through both its float and its 16-bit decode calls.
- **Encoding.** 48 kHz mono, 20 ms frames, VoIP application, 32 kbit/s target; the input is the mono downmix of the 12
  reference decodes (321 s of speech and music), best of 3 runs, one crate at a time, on one core of a 2.4 GHz Xeon
  Gold 6148 (x86-64, release build, no `target-cpu` flag). "62x" means 62 times faster than real time; a 20 ms frame
  has a 20 000 µs budget. `ruopus`'s complexity setting does not change its speed.
- **The encoders' output is valid Opus.** Each encoder's complexity-10 stream (16 031 packets) was decoded by
  `opus-pure`, `ruopus` and `opus-rs`: no final-range mismatch in any of the 15 combinations.
- **Decode** is the 641 s of audio in the 24 conformance decodes divided by the decoding time (five crates running at
  once, one core each).
- **`unsafe` sites** count code lines in `src/` that open an `unsafe` block, function, impl or extern block (command
  in the probe doc linked below). In `opus-pure` they are SIMD kernels (SSE, AVX2 with FMA, NEON) chosen at run time by CPU-feature detection,
  plus one `get_unchecked`. CrewCraft's own crates stay free of `unsafe`; a dependency's is reviewed, as here.
- **Ruled out before the run:** `opus1` (needs Rust 1.98), `symphonia-opus` (MPL-2.0, decode only), `opus-decoder`
  (decode only), `audio-codec` (no final range). `ruopus` is tested with its default features off (the default
  `spectrograms` feature pulls in `pkg-config`) and `std` on.

**Risks we accept with `opus-pure`.** It is young (first release 2026-08-27) and has few maintainers; its 132 `unsafe`
sites are SIMD code; its encoder speed on a phone is not measured yet. If it stalls, `ruopus` is the conformant
fallback (after its speed is fixed) and `opus-rs` the nearest fast one (after vector 07 is fixed); libopus through `cc`
stays the last resort. The audio pipeline task adds the dependency, its entry in `tools/rust-only.sh`'s list of crates
that must stay pure Rust, and a phone encode test.

The program, the commands to rerun all of this and the cross-check against the original `opus_compare.c` are in
[probes/opus-conformance.md](probes/opus-conformance.md).

**Built (T360e2).** `crates/audio` (`crewcraft-audio`) is the call audio on `opus-pure`, with no device I/O (capture
and playback are a separate decision): `VoiceEncoder` and `VoiceDecoder` for 48 kHz mono in 20 ms frames, the VoIP
application, configurable bit rate and complexity, in-band FEC on (for an expected 10 % loss) and DTX off by default,
taking and returning `f32` or `i16` PCM; a `JitterBuffer` keyed by RTP sequence numbers (16 bits, wrapping) and
timestamps that starts after a set number of packets, reorders within a bounded window, drops late packets, conceals
underruns and reports every loss; and a `Receiver` that plays one frame per tick, rebuilding a lost packet from the next
packet's FEC copy when it has one and concealing it otherwise. Its test checks relations, not sample values: a tone
keeps its frequency within 1 % and its level within 3 dB; reordered packets come out in order; a lost packet is
concealed, or recovered from FEC and then closer to the real frame than concealment; a late packet is dropped; and
random bytes, single-bit changes and truncations never make the decoder or the receiver panic. `tools/rust-only.sh`
keeps `crewcraft-audio` and `opus-pure` free of C.

**Built (T449).** `crates/call-media` (`crewcraft-call-media`) is the app's side of a call's sound: `CallMedia` makes the
offer for the media server (one section for this person's voice, 15 to receive others), codes and encrypts 20 ms frames
from the microphone, and mixes what the others say. It has no sockets, no devices and no clock of its own; the app gives
it those, and the keys (`crates/call-crypto`). A frame says only its key id, and everybody counts key ids from 1, so the key
that opens a frame says who sent it. Frames are played in the order of the counter inside the encryption, each once, so the
media server cannot repeat or reorder what somebody said. When a connection is lost, a new session in the same
`CallMedia` goes on with the frame counter: two frames with one counter under one key would give the key away. Muting sends
nothing at all, so the media server and the others can see that somebody is muted. Everybody in a call holds everybody's
sender key, so a participant could send in another's name; the media server's per-device sessions are what stands
against that. The app's call runs on it (T451, below), with echo cancellation (T453, below).

**Audio devices, built (T450).** `crates/sound` (`crewcraft-sound`) lists the microphones and speakers and opens one, the
system's default or a chosen one, always as 48 kHz mono in 20 ms frames ([NON-RUST-DEPENDENCIES.md](NON-RUST-DEPENDENCIES.md)
says what it is built on). A device is used as the system has set it up, and its format, channels and rate are converted
here, so a call changes nothing for other apps. The speaker sets the pace of what is played. A device that is unplugged
or falls still for two seconds is reported as lost, and the app opens another. `cargo run -p crewcraft-sound --example
sound_check` tries a computer's devices by hand. Checked that way: PulseAudio 16, PipeWire 0.3.65 and a Mac's speaker. Not
yet: Windows and any real microphone.

**Sound in the app's calls, built (T451).** `apps/crewcraft/src/call_sound.rs` runs one thread for the call the app is in:
the `CallMedia`, its UDP socket, the microphone and the speaker. The worker owns the call and speaks to the chat server.

1. On entering a call it asks for the media server's address and a credential (`CallJoin` again, which brings them), has
   the thread make an offer, sends that (`CallOffer`) and hands the answer in. When the session with the media server is
   lost, it does so again after 1 second, then 2, up to 15, with a fresh credential each time. The call itself goes on.
2. While in a call it reads the call's room every half second, so keys reach the thread soon. This person's next sender key
   is used 1.5 seconds after it is made, so that the others have it by then; until then the one before is used, whose
   voice the media server no longer sends to whoever left.
3. A microphone or speaker that is missing or goes away costs only its half of the call. It is tried again every 3 seconds.
4. The thread ends, and the microphone closes, with the call: leaving, the server ending it, being taken out of the room,
   signing out, the session running out, taking the call over on another device, closing the app. It does not end when
   only the connection to the chat server is lost: that comes back by itself, and the call goes on meanwhile.
5. Muting sends nothing at all. The microphone stays open, so the system may still show it as in use.

**Choosing the devices, built (T452; cameras T462).** The Devices button in the call bar, or "Choose the microphone,
speaker and camera for calls" in the Ctrl+K box at any time, lists the computer's microphones, speakers and cameras (the
button is called Sound in an app that offers no camera). A choice counts at once, in a running call
too, and is kept in `sound.toml` in the app's data folder: it belongs to this computer and not to the person, because
devices do. `crewcraft sound` lists and chooses the same at the command line. While the chosen device is away the system's
is used and the call bar says so; the chosen one is tried again every 3 seconds and taken back when it is there. With no
choice the system's device is used, and which one that is, is asked when a call starts or a device is lost.

**Echo and noise, built (T453).** What the microphone took goes through `crewcraft_call_media::Cleaner` before it is
sent: WebRTC's own echo canceller, noise suppression and high-pass filter in `sonora`, a Rust port with no C in it
(BSD-3-Clause). It is told every frame the speaker is given and finds the time between playing and recording by
itself. Measured on made-up speech with an echo as loud as the person: 38 dB less in the first second and 50 dB after
that, at delays of 40, 200 and 400 ms; still 45 dB when the two devices' clocks differ by 100 ppm; 0.15 ms of one
server core for every 10 ms of sound. In a whole made-up call with an echo at both ends and both people speaking
without a pause, a voice is sent 1 to 3 dB quieter, and up to 11 dB in its worst second. A changed delay is relearned
in some seconds, and a fresh canceller learns faster, so another device gets a new one. A frame of a muted microphone
goes through it too and is then dropped. It is always on. A steady tone, such as music on hold held to the microphone,
is taken for noise. No automatic level for quiet microphones yet.

The window has a call bar above every pane: mute (Ctrl+D), the way back to the call's room, who speaks, and what is wrong
with the sound. A server without a media server, and an app that cannot use the devices, say so there.
Not yet: a level meter.

**From the command line, built (T454).** `crewcraft lab call`, beside the development client `lab chat` and like it only
for a server on the same computer, enrolls a device, signs in, and starts the call of a room or joins the one there is. With a meeting's number it joins that meeting (T531).
It uses the microphone, speaker and camera of `crewcraft sound`, takes `mute`, `unmute`, `camera on`, `camera off`,
`screen on`, `screen off`, the commands for hands and reactions below, `who` and `leave`, and prints what the call
bar would say. A terminal that closes leaves the call. The call is the window's own: `apps/crewcraft/src/call_command.rs`
only drives the worker. An installed app's own sign-in cannot be used from the command line yet.

**Hands, reactions, muting and the spotlight, built (T510).** `CallAct` (`crates/proto/src/call_acts.rs`) goes over the
device connection, not the media server, and its answer says how the call is; the app asks again every half second.
The chat server keeps it in memory with the call, so after a restart hands are raised again. It sees who raised a hand
and who reacted, as it sees who is in the call.

- Everybody in a call raises and lowers their own hand and reacts with one of the six reactions messages have. Hands are
  listed in the order they went up; a reaction shows for five seconds.
- Whoever started the call or called its meeting leads it, and so do the room's admins and owners: they mute everybody
  else, take hands down, and choose one person whose picture is large for everybody. A person's own choice of a large
  picture goes before that.
- **Muting others is a request that apps follow.** The app mutes its microphone once and says who asked; its person may
  unmute. The sound is end-to-end encrypted and the server could not tell silence from speech, so nothing is enforced
  there: an older app stays on, and a changed app could. Who must not be heard is no presenter where only presenters may
  speak (below), or is removed from the room.
- `crewcraft lab call` takes `hand up`, `hand down`, `react NAME`, and for whoever leads `mute others`, `hands down`,
  `hand down PERSON`, `spotlight PERSON` and `spotlight off`.

**Who may speak and present, built (T565).** Everybody may speak, show a camera and share a screen when a call begins.
Whoever leads it can leave each of the three to presenters, and says who presents (`crates/proto/src/call_roles.rs`).
Whoever leads may always do everything.

- **The media server enforces it.** The chat server tells it on the control connection what only some may send in a call,
  and who they are (`Limits`), before anybody's offer for that call goes there and again on every new connection. What a
  person may not send is passed on to nobody, whatever app they have.
- The app mutes the microphone and stops the camera and the screen of somebody who may not have them on any more, says
  why, and turns on nothing that nobody would get. What a person may do again is theirs to turn on.
- The roles belong to the call and are in the journal: a presenter who comes back still is one, and after a restart the
  call is as it was. The next call of the room begins without them, unless it is that of a meeting for which
  they were chosen beforehand (docs/MEETINGS.md, T566).
- A guest of a meeting is no presenter: where only presenters may speak, a guest listens.
- An older app does not say that its person is not heard. Its call goes on, and nothing of it is passed on.
- What a section carries is told by its place in the offer, and the media server cannot look into the pictures. So
  somebody who may show a camera but no screen can, with a changed app, send their screen as a camera.
- **Update the media server first.** One from before this ends the connection when it is told of limits. Nobody then
  comes into the sound of a call that has or had some, and the other calls go on.
- `crewcraft lab call` takes `only presenters` with any of `speak`, `show` and `share`, `everybody`, `present PERSON` and
  `present no more PERSON`.

**Cameras, built (T458).** A camera can be turned on in a call, and everybody in it gets the picture. `crates/video` has the
cameras (`kessel-video`: V4L2, Media Foundation, AVFoundation, Camera2) and the codec (VP8 at no more than 640 by 480, 15
pictures and 500 kilobits a second). In the app, `call_pictures` runs beside the call's sound:

- The camera and its encoder have a thread while the camera is on, and what the others show is decoded in another, so no
  voice waits for a picture.
- The newest picture of each person is put on a stage (`CallStage`) that the window draws from. Older ones nobody drew are
  dropped, so a window that is slow or hidden holds nothing up. When decoding falls behind by 60 frames the picture starts
  again with a keyframe.
- A picture from somebody else's app is decoded only up to 2560 by 1600, and a frame that cannot be decoded costs no more
  than the wait for a keyframe.
- The camera is off when a call begins, and closes when it is turned off or the call is over. One that is missing or
  unplugged is tried again every three seconds.

`crewcraft lab call` takes `camera on` and `camera off`, and says who shows a camera.

**Cameras of a phone, built (T461).** The same thread opens them; what differs is in `apps/crewcraft/src/phone_sound.rs` and
`Cameras` of `crates/video`:

- A phone offers one front and one back camera, however many it has. Each call begins with the front one, and "Use back
  camera" and "Use front camera" in the call bar change between them.
- The person is asked when they first turn a camera on, once in a call. Android shows a second question on top of the
  first, so there the microphone and the camera are asked for one after the other (`Questions`).
- The picture is upright however the phone is held, so it can be higher than wide. It may then be as large as a wide one,
  480 by 640.
- The front camera is shown to the person as a mirror, the back one is not.
- With another app in front the phone takes the camera away. The others see no picture then, the voices go on, and the
  picture comes back with the app.

**The pictures in the window, built (T459).** "Turn camera on" is in the call bar, on Ctrl+Shift+D and in the Ctrl+K box; a
video call starts with the camera on for the person who starts it, and for nobody else. The pictures are between the call
bar and the pane that is open, whichever that is (`crates/desktop-ui/src/call_stage.rs`):

- All have one size, as large as fits. Pressing one makes it large with the others beside it, below it on a phone, and
  pressing it again puts it back. A screen share is large from the start.
- The pictures take up to a third of the window, or three quarters with "Larger pictures", and can be hidden. The others
  still see the person's camera then. On a phone they leave space for the message box, unless they are made larger
  (T466).
- One's own camera is shown as a mirror, except a phone's back camera. The others see it as it is.
- The call has the window drawn when a picture arrives; nothing is drawn for the call otherwise.

**The call in its own window, built (T562).** "Pop out the call" in the call bar, Ctrl+Shift+O or the Ctrl+K box moves the
pictures and the buttons of the call into a second window of the system's (`crates/desktop-ui/src/call_window.rs`); the
first window goes on with the rooms and keeps the microphone's button.

- "Bring the call back", the same keys and closing that window all put the call back into the first one. None of them leaves
  the call; "Leave call" does. The next call begins in the first window.
- "Keep on top" holds the window above those of other apps. It is not offered on Wayland, where no app may ask for that.
- The first window can be minimized meanwhile. Choosing what to share is asked there, and brings it back to the front.
- Ctrl+D, Ctrl+Shift+D, Ctrl+Shift+H and Ctrl+Shift+O work in the call's window too.
- A phone has no second window, and does not offer it.

**A call on hold, built (T649).** "Hold" in the call bar, in the call's own window or in the Ctrl+K box puts the call on hold: the
app closes the microphone, the speaker, the camera and a shared screen of that call, and the person stays in it. A bar for each
call on hold says where it is and who is in it, with Resume and Leave. A call that rings meanwhile has "Hold and join" beside
"Join"; "Join" alone leaves the call one is in, as before. Resuming a call while in another one puts that other one on hold.

- On the wire it is act 12 of request 96 (`CallAct::Hold`), only with `more::CALL_HOLD`. The server tells who has the call on
  hold in frame 203, and the media server drops them, so no device of theirs hears the call. Joining again ends it: there is no
  act of its own for that. The server keeps it in memory only. After a restart the app says it again.
- The app keeps its place in the call with a heartbeat each 20 seconds, and goes on exchanging keys, so whoever comes meanwhile
  can be heard at once after Resume. Somebody muted is still muted then. The camera and a shared screen are not turned on again.
- A hand that is up, a reaction and the spotlight go when the person puts the call on hold.
- Going on with the call on another device ends the hold on this one.
- The others read "On hold: ana@example.org.", and hear it from a screen reader. Nobody hears music. An app from before this
  shows the person in the call as if they were silent, and so does the page for guests.
- `crewcraft lab call` takes `hold` and `resume`, and `who` says who is on hold.

**Moving a call to another device, built (T651).** A person who is in a call with one device reads "In call on another device" on
their others, with "Move call here" in the room's header, on the page of calls and in the Ctrl+K box. Pressing it joins
there as before, and the first device says that the call goes on on another one. An app that was closed without leaving is
counted as in the call for up to 75 seconds, so it offers the same to the person who starts it again.

**Ringing somebody into a call, built (T650).** "Add somebody" in the call bar, in the call's own window or in the Ctrl+K box finds
a person by address and rings them for 30 seconds, also in a room they have muted, but not in their quiet times. Everybody in the
call reads who is being rung, and whoever rang them is told when they did not answer.

- Somebody who is not in the call's room is not added to it: they would read everything that was written there. The app asks
  instead whether the call goes on in a new room, named after the people in it. It makes that room with everybody who is in the
  call and the new person, starts the call there, leaves the old one and rings all of them. Nobody is moved: each joins the new
  call or stays in the old one.
- "Leave the call once they and somebody else are in it" hands the call over. With only two people in it nobody would be left to
  talk to, so the app waits for a third. It gives up when nobody is being rung any more.
- On the wire it is act 13 of request 96 (`CallAct::Ring`), with the same feature as a call on hold (`more::CALL_HOLD`). Frame 203
  also tells who is being rung, and the person who is rung gets push 93 (`CallRung`) with the room's open call. Anybody in the
  call may ring anybody of its room. The server keeps it in memory only.
- Nobody is rung into a call with guests: one joins that through its meeting.
- An app from before this does not ring for it. It rings when the call begins, as before.
- `crewcraft lab call` takes `ring PERSON`, `bring PERSON` for the new room, and either with `and leave`.

**Small groups, built (T652).** Whoever leads a call splits it with "Small groups" in the call bar, in the call's own window or in the
Ctrl+K box: how many groups, for how long or until they bring everybody back, and who is in which. People are dealt into the
groups in turn, and each can be put elsewhere before and while the call is split. Who is in no group, as whoever leads the call
is at first, hears only the others who are in none. Everybody reads where they are, with whom and how many minutes are left.

- **The media server enforces it.** The chat server tells it on the control connection who is in which group (`Groups`), before
  anybody's offer for that call and again on every new connection, as it does with the presenters. What somebody sends is passed
  on only within their group, whatever app they have. While the chat server cannot reach the media server, a change waits.
- **The keys stay the whole call's.** Nobody gets sound or pictures of another group, so nobody can play them. Whoever runs the
  media server could pass them on to somebody in the same call; they still cannot hear them themselves.
- In a group everybody may speak, show a camera and share a screen, also where only presenters may outside. Outside the groups the
  choice goes on as it was.
- Whoever leads the call visits a group by putting themself into it. Anybody may leave their group, and is then in none; only who
  leads the call puts them back. Raised hands are seen in the whole call, with the group, so that a group can ask for help.
- A guest can be in a group. Their page says in which, and who is in another.
- Who leaves the call and comes back is in their group again. Who joins while the call is split is in none until they are put into
  one. When the last one leaves their group the call is not split any more.
- The server keeps the time, so everybody comes back also when whoever split the call is gone. The groups are in the journal
  (`Op::CallGroups`), so a restart of the server brings nobody together.
- On the wire they are acts 14 and 15 of request 96 (`CallAct::Split` and `CallAct::Place`) with `more::CALL_GROUPS`, and frame 204
  has the groups. An app from before this hears only its group too, but does not say so.
- **Update the media server first**, as for the presenters. One from before this ends the connection when it is told of groups.
  Nobody then comes into the sound of that call; the other calls go on.
- `crewcraft lab call` takes `groups NUMBER` with or without `for MINUTES`, `groups off`, `group NUMBER` or `group off` for
  oneself, and either with a PERSON.

**Sharing a screen, built (T460).** "Share screen" is in the call bar and in the Ctrl+K box of a computer.

- Where the system has a dialog of its own to choose with, that one asks (Linux through its portal, macOS 14). Elsewhere
  the window lists the screens and windows there are (Windows, X11 without a portal, older macOS). Nothing is shared before
  the person has chosen, and the call bar says that it is until "Stop sharing" is pressed, the window is closed, the system
  ends it or the call is over.
- A screen is sent at up to 1920 by 1080, 8 pictures and 2.5 megabits a second, with the pointer. Where nothing changes it
  is sent again each second, because a picture nothing comes from counts as over.
- One share is seen at a time. Whoever shares while somebody else does is told that theirs is seen afterwards.
- One's own screen is not shown on the stage: showing it would change it.
- `crewcraft lab call` takes `screen on`, which lists what there is, `screen on` with a number, and `screen off`.

A page of small writing is one frame of 200 to 400 kilobytes, some 300 packets. Sent at once
it does not fit in the buffers on its way and never arrives. So the packets of pictures leave at a steady rate
(`crates/media-pace`: 10 megabits a second from an app, 16 from the media server to each participant), while the voice goes
past them.

**Lost packets, built (T464).** Whoever receives a picture asks for a lost packet again, and WebRTC gives it up when a
hundred newer ones are here. So a packet that is sent again goes before all that wait, and for a minute after one the
others leave at 7 megabits a second at most, which leaves time to ask. A page after one that stayed on the screen for a
second starts anew: as fine as the old one had become it takes two or three times as many packets. With one packet in
fifty lost on each part of the way, 3 of 150 pages did not arrive (13 before), and with one in twenty 25 of 150 (66
before).

**Slow connections, built (T463).** Pictures take what a connection carries, and the voice keeps its place on it.
- Each side measures the way from it: the app to the server, and the server to each participant. Once a second it looks at
  how long an answer takes and how many packets were lost (`Flow` in `crates/media-pace`). When answers take longer than
  they did, or more than one packet in ten is lost, the rate falls to what got through. It rises again slowly.
- The app makes its pictures to that rate: fewer bits, and with few bits a smaller picture (two thirds, a half or a third
  of the width). Beside a shared screen the camera gets a fifth.
- The server cannot make a picture smaller. It tells whoever sends one what the others can take (REMB, a standard message
  of WebRTC), and all see the same. So that one slow connection does not spoil it for everybody, there is a floor: 400
  kilobits a second for a screen and 160 for a camera, or 120 and 60 where only two are in the call.
- Somebody who cannot take the floor does not get that picture, and hears everybody. The screen goes before the cameras.
  It is tried again after 15 seconds, and after twice as long each time that was too early, up to five minutes; a
  try that fails ends at once.
- The call bar says so (T465): "Your connection is too slow for the screen of ...". Whoever shows a picture
  sends a mark each second, a sealed frame that begins with the byte 3 and counts under a key id of its own (3 and 4 times
  2^32 above the sender key's). The server passes it on only where there is no room for the picture, and an app that gets
  nothing but marks for three seconds says what is missing.
- A picture that begins while a connection does not carry everything waits until it is known whether there is room.
- When a connection turns out to be too narrow, the voice breaks up for the first seconds: some four in the tests.

str0m's own measurement of the network was tried and not taken, because it sends 50 kilobits a second at all times, also
while everybody is muted.

Not yet: pictures in a window of their own, sharing from a phone, the sound of what is
shared.

**Phones, built (T455).** The same call runs on iPhone and Android. `apps/crewcraft/src/phone_sound.rs` tells the phone
when the app is in a call, before the first device opens and after the last one closed, and has the person asked for
the microphone once in a call; until they allow it, they hear the others and the call bar says what is missing. The phone
chooses the devices: it takes the headset that is connected, so there is no Sound button. A call goes on behind other
apps and with the screen off, on Android through a service with a notification (T456). [MOBILE.md](MOBILE.md) says
what each phone does.

**Voice messages, built (T567).** Not a call, but on the same devices: `apps/crewcraft/src/voice_clip.rs` records with the
microphone chosen for calls and plays on the speaker chosen for them, each on a thread of its own, and
`crates/audio/src/clip.rs` codes it as Opus in Ogg (RFC 7845), mono, about 24 kbit/s, 180 KB a minute. The echo and noise
filter of calls does not run on it. Nothing is written to the disk: what was recorded goes to the room as an upload, and what
is played is fetched into memory, at most 8 MiB. None begins in a call, and joining one ends a recording. A file from
somebody else is read with limits: what is damaged ends it early, and it is never played for longer than the sound in it.

**Nobody answered, built (T568).** When a call that the person began in a direct message is over and the other one was
never in it, the row above the message box offers to leave a voice message (`crates/desktop-ui/src/unanswered.rs`). It is
the voice message above, sent like any other: the server knows nothing of it. The window decides from the call's own
reports, so an app that was not in the call offers nothing. `crewcraft call` says that nobody else came.

**How a call was, built (T580).** An app that leaves a call says once how its sound was: `CallReport`
(`crates/proto/src/call_report.rs`), with how far the connection came, how long that took, how often it was lost, how many
seconds it was good and poor, and whether there was a microphone and a speaker. `apps/crewcraft/src/call_report.rs` keeps
that during the call; every 5 seconds it asks the media session what was lost each way and how long a packet took
(`CallMedia::take_carried`). The server takes a report only from somebody who was in that call, and adds it to the counts of
the day the call started, which `crewcraft-server call-quality` shows ([SERVER.md](SERVER.md)). Nothing about what was said
or shown is in it, nor an address or a device. Only the voices are judged, not the pictures.

**A poor connection is said, built (T581).** What two looks in a row saw, the person is told until two in a row saw nothing of
it: the others do not hear all they say, they do not hear all the others say, or what is said arrives late. The call bar and
the call's own window say it, and `crewcraft call`; a screen reader hears it too, and that it is good again. When somebody else's
way to the server is the bad one, the people who hear them are told that they do not hear everything: their app cannot
know where it was lost.

## Networks without UDP (T363d)

**Built.** Some networks let no UDP out. The media server can take a call's media over TCP as well, as ICE over TCP (RFC 6544)
does it, which browsers know too: each datagram has its length before it (RFC 4571), and everything in it is encrypted as on UDP.
It is off until `media.toml` says where to listen, because an open TCP port can be seen by whoever scans for one, and the UDP
socket cannot:

```toml
[media]
tcp-listen = "0.0.0.0:3478"
tcp-public-address = "203.0.113.10:443"   # optional: where people reach it, when it is not the IP of public-address
                                          # with the port of tcp-listen
```

Port 443 gets through most often. The answer to whoever joins then names the address. An app that is not through on UDP after
1.5 seconds connects there, at the IP address of the media server it already has, and ICE takes the way that works, UDP first.
The next session of the call tries UDP first again. Apps from before this ignore the address.

Nobody gets a byte from that port before a session of this server took their first datagram, which needs the password that the
chat server handed out with the answer. Whoever sends anything else is cut off at once, whoever says nothing after 5 seconds. At
most 64 such connections wait, 16 from one address; the oldest makes room. A connection from which no session takes anything any
more is closed after 30 seconds.

What a connection has no room for is lost, a whole datagram at a time, as on UDP: a voice that is late is worth nothing. Still, TCP
holds back what comes after a lost packet, so on a bad network a call over TCP has more gaps than one over UDP.

A network that lets out nothing but TLS, or only through a proxy, is not helped by this.

## The app (T360g)

**Ringing, built (T476).** A call that someone else starts while the app is signed in rings for 30 seconds: the window
shows who calls and where, with Join and Not now, the system shows a notification, and a computer plays a tone
(`ringer.rs`, made there, no sound file) on the speaker chosen for calls. It stops when the person joins on any device,
says Not now, or the call ends. A call that was going on when they signed in does not ring, nor does one in a room that
notifies them of nothing, or while it is quiet on that computer. During a call another one shows without the tone. The
tone is turned off with the choice of speaker or with `crewcraft sound tone off`, and `sound.toml` keeps that; Mute
sounds (T490: the tray's menu, the same dialog, `crewcraft sound all off`) silences notifications too. Phones
show the bar only: a tone there has to follow the phone's silent switch, and ringing while the app is closed comes with push.

Call buttons in the room header; a ring (toast, tone, desktop notification) and a "call in progress, join" banner;
a call stage in the main area with grid and focus layouts that can pop out; mute, camera and screen-share controls;
device choice; in-call chat in the side pane. Missed calls in Activity.

## Later

- A relay inside TLS on TCP 443, answering only to its own server name, for networks that let only TLS through: if ICE over TCP
  (T363d) turns out not to be enough.
- Guest meetings with the lobby, and staff-only meetings (REQUIREMENTS 2.5); the calendar: designed in [MEETINGS.md](MEETINGS.md).
- Background blur without any outside service.
- Recording and transcription, with consent and, for encrypted calls, a visible per-call opt-in.
