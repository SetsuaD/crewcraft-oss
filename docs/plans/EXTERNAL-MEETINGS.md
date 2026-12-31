# External guest meetings, a no-install meeting helper, and scheduling (build plan)

Status: approved by the owner on 2026-12-03, with the recommended option for every decision in section 10 (D1 to D9
all A). Building starts with G1. No outside person receives a meeting link until the owner has reviewed the whole flow
and written that it may go live (section 9).

This plan pulls three pieces ahead of the rest of their milestones:

1. **Guest meetings in an ordinary browser**: a person outside the organization opens a link, checks camera and
   microphone, waits in the lobby, is admitted, and has audio, video and screen sharing with staff. This is the guest
   part of M7 (REQUIREMENTS 2.5 "Guest meetings", 2.13).
2. **A small meeting helper for Windows and macOS** that runs without being installed. Section 5 says what it could add
   that a browser cannot, and recommends deferring it.
3. **Scheduling from the organization's side**: create a guest meeting, then send the invitation by email with the
   link and an iCalendar file. This is the invitation slice of M9 (REQUIREMENTS 2.16 "Invitations").

It builds on what is already merged, and repeats none of it: staff meetings and the calendar (T370a, T370b, T370b2),
guest links and the lobby (T370c, T370d), the guest check at the media offer relay (T370e), the loopback HTTPS guest
lobby (T370f), the media server and its pure-Rust DTLS and SRTP (T362a, T363a, T363b, T360b3 to T360b6), SFrame and
call keys (T360c, T360d1 to T360d3) and Opus audio (T360e2). [MEETINGS.md](../MEETINGS.md) and
[CALLS.md](../CALLS.md) are the designs those tasks built; this plan only adds to them.

## 1. What exists and what is missing

| Piece | State on `main` | Missing for a guest meeting |
|---|---|---|
| Guest meeting record, link code, lobby, admit, decline, remove, close | done (T370c, T370d) | nothing |
| Guest entrance over HTTPS: lookup, knock, status, leave | done: in the loopback lab (T370f), with media signalling and events (T370k), and on an entrance that stays dark to strangers (T370p) | a soak and the owner's review (G5, G6) |
| Media server: admission by credential, forwarding, drops | done: audio (T363a), camera and screen share (T363c) | TCP for networks that block UDP |
| Gate tokens for guest links | made and checked (T370g), asked for by the entrance (T370p), and in the links the app makes (T370r) | nothing |
| Guest media credential and offer relay check | done (T370e), with its route (T370k) | nothing |
| SFrame and sealed sender keys | done for enrolled devices (T360c, T360d) and for a guest's keys (T370k) | nothing (T370m) |
| A guest page that does anything | done (T370l): see, hear, be seen and heard, share a screen, encrypted (T370m); tried in Chromium and Firefox by the lab (T370n) | Safari, and a real phone |
| The staff side of a call in the desktop app | done: the app has its own stage, with microphone, cameras and screen sharing | nothing |
| Invitations | the join link, the iCalendar file and the email message (T370j, T370h, T370i), and Invite guests in the app, which makes and saves them (T370r) | telling guests that a meeting moved or is cancelled |

## 2. Architecture

### 2.1 The parts and who owns what

| Crate or app | Owns, for this plan |
|---|---|
| `crates/proto` | the guest HTTP request and reply shapes that are not already typed, the gate token's wire form |
| `crates/server-core` | `guest_gate` (minting and checking gate tokens, section 3), guests in the call (`guest_calls`), the join window |
| `crates/client-core` | `invitation` (iCalendar, the email message, the join link), the host's "join in browser" request |
| `crates/sframe` | unchanged; compiled to WebAssembly as well, so the browser uses the same SFrame code as the apps |
| `apps/crewcraft-server` | the public guest listener (`guest_lab::public`, on the T370f lab's code), its budgets and certificate reload, the offer and event routes |
| `apps/crewcraft-media` | video and screen-share forwarding, keyframe requests, ICE over TCP |
| `apps/crewcraft-guest-web` (new) | the guest and host browser client: device check, lobby, call stage, SFrame in the browser's encoded transform. Rust to WebAssembly through `wasm-bindgen` and `web-sys`, no handwritten JavaScript (AGENTS.md rule 11). Served by the guest listener |
| `apps/crewcraft` and `crates/desktop-ui` | "Invite guests" (writes the invitation), "Join in browser" for the host, lobby control (already there) |
| `xtask` | `cargo xtask guest-web`: builds the page. The acceptance check of section 6, the real servers and two headless browsers in one call, is an example of `apps/crewcraft-guest-web` |
| `apps/crewcraft-meet-helper` (deferred, section 5) | the portable helper, only if the owner chooses to build it |

### 2.2 Media path

Every participant, guest or staff, sends media to the organization's own media server (a selective forwarding unit) and
receives the other participants' media from it. Nothing goes through an outside service.

- **Transport:** WebRTC, as CALLS.md decided. The browser's own WebRTC stack on the guest side, str0m on the media server.
  The browser's media stack is part of the browser, not a dependency CrewCraft compiles or ships, so it needs no row in
  NON-RUST-DEPENDENCIES.md.
- **Codecs for guest meetings:** Opus for audio (every browser has it; the apps decode it with `opus-pure`) and **VP8**
  for video and screen share, because it is the one video codec every current browser offers in WebRTC. The media
  server forwards frames without decoding them, so it needs no codec at all. The apps' native video codec is still the
  open question CALLS.md "Audio and video" records; it does not block a browser-only meeting.
- **End-to-end encryption:** each sender encrypts every frame with SFrame before the browser packetizes it, through the
  browser's encoded-transform interface, with `crewcraft-sframe` compiled to WebAssembly running in a worker. The media
  server sees RTP headers and ciphertext only, exactly as for the apps. Browsers differ in which form of the encoded
  transform they offer; T370m measures each one instead of assuming, and decision D3 says what happens on a browser that
  has none.
- **Keys:** a guest makes a fresh X25519 key pair in memory for each visit and publishes the public half through the
  guest entrance once admitted. Staff seal their sender keys to it as they do to an enrolled device (T360d1), and the
  guest seals its sender key to each participant's published key. Every departure rotates keys (T360d2), so a removed
  guest gets nothing sent after the removal. The honest limit: a guest has no enrolled device, so the guest's key is
  vouched for by the organization's chat server alone. End-to-end encryption here protects the media from the media
  server, the network and anything between, not from the organization that runs the chat server, which is the party the
  guest chose to meet. A short code both sides can compare aloud can come later.
- **Size:** the first version is for small meetings: up to 8 participants, and one screen share at a time (decision D7).
  Each participant's offer carries fixed receiving sections (7 for cameras, 7 for audio, 1 for the screen share), which
  is the model T363a already uses, so nobody renegotiates when someone joins. Larger meetings need simulcast and
  renegotiation, which are M12 work.
- **Networks that block UDP:** the media server also listens for ICE over TCP (T363d, built: [CALLS.md](../CALLS.md)), so a guest behind a firewall that
  allows only outgoing TCP still connects, with no relay service. A TURN-style relay over TLS on port 443 (CALLS.md
  "Later") is built only if the lab shows networks that ICE over TCP does not get through.
- **Bandwidth** is the host's own: each participant's video is sent once to the server and once from the server to
  every other participant. A 4-person meeting at about 1.5 Mbit/s per camera needs roughly 18 Mbit/s of upload from the
  server. The admin guide states it.

### 2.3 Signalling

Staff keep using their device connection (mutual TLS, the existing call requests). Guests use the guest entrance's HTTP
routes, which T370f limited to lookup, knock, status and leave. This plan adds, still JSON over HTTPS, each with the
guest's proof in `Authorization` and the gate token in the path (section 3):

| Route | Does |
|---|---|
| `POST /m/<gate>/v1/guest/offer` | an admitted guest's WebRTC offer, through the T370e relay check, answered with the media server's answer |
| `POST /m/<gate>/v1/guest/key` | the guest's public key, once per visit |
| `POST /m/<gate>/v1/guest/seal` | the guest's sender keys, sealed to the others |
| `POST /m/<gate>/v1/guest/events` | a long poll (held at most 25 seconds) that answers how things are now: the guest's state, who is in the call and the sender keys sealed to the guest |

Built on the loopback lab (T370k, [MEETINGS.md](../MEETINGS.md#guests-in-the-call)). Which section carries whom is not told: the
key id in each frame says it.

The existing four routes move under `/m/<gate>/` in the public mode. The proof keeps its T370f form and rules: never in
a URL, a cookie or browser storage, held in memory, cleared on leave.

### 2.4 Recording and storage

- **No recording.** Media is end-to-end encrypted and the server never holds a key, so it cannot record. A future
  recording feature needs a visible opt-in in the call (REQUIREMENTS 2.5) and is not part of this plan.
- **What is stored:** the meeting record and the guest records T370c already journals (display name, decisions and
  their times), the gate key (section 3), and nothing else. No media, no chat transcript beyond the room's own messages,
  no guest email address (an invitation's addresses stay in the organizer's mail, section 4). Source addresses stay in
  the rate limiter's memory and are never journaled, as T370c decided.

## 3. Guest admission against a dark network

The organization's rule is that a service open to the internet demands a client certificate and closes every failed
connection with zero bytes of application data. A guest has no client certificate, so the guest entrance is the one
deliberate opening, and it is built so that it behaves as dark to anyone who does not hold a current link.

### 3.1 The link

A guest link has two secrets with two different jobs:

```
https://<guest host>/m/<gate>#<code>
```

- **`<gate>`, in the path:** 43 characters of unpadded Base64url over the meeting id (8 bytes), the link's expiry
  (8 bytes) and a 16-byte tag, an HMAC-SHA256 under a 32-byte gate key the server makes at first start and keeps
  owner-only. It proves the link was made by this server for this meeting and is not past its expiry. It grants
  nothing but the right to be answered at all. Rotating the gate key turns away every outstanding link at once.
- **`<code>`, in the fragment:** the existing 24-character, 120-bit guest code (T370c). Browsers never send a fragment
  to the server, never put it in a `Referer` header, and proxies never log it. The page reads it, removes it from the
  address bar at once (`history.replaceState`, so it does not show in a screen share or in history) and sends it only
  in the body of `lookup` and `knock`, as T370f specifies.

So a copied path without the fragment loads a page that can do nothing, and a guessed path is refused before any page is
served.

### 3.2 What the public guest listener does

| A connection that... | gets |
|---|---|
| completes TLS and sends a request whose path does not start with a valid, unexpired gate | the connection closed with no response bytes |
| has a valid gate for a meeting whose link is closed, cancelled or past its join window | the connection closed with no response bytes |
| has a valid gate and asks for the page or its assets, also with a query that a mail program added | the page, `Cache-Control: no-store`, a same-origin content security policy, no referrer |
| has a valid gate and calls a guest route with a wrong code or proof | T370f's uniform refusal (only someone holding a live gate ever sees one) |

And around that:

- **Dark when idle** (decision D9): while no guest link on the server is live, the listener closes every connection
  after the TLS handshake.
- **Separate listener and name:** the guest listener has its own address, port, certificate and host name, as the
  T370f lab already does. The staff listener is untouched and keeps refusing anything without a device certificate.
- **Budgets for a real network:** at most 256 connections at once that have shown a live gate, and 32 of them from one
  address (one IPv6 /64). This plan said 8, but several guests may sit in one office, and each holds a connection while
  they wait for news. Both numbers can be set. A connection that has shown no gate yet takes none of these places; when
  too many wait, the oldest of the busiest address goes. The five-second handshake and header deadlines, the 8 KiB header
  and 4 KiB body limits and the 64 KiB limit for an offer are fixed.
- **Certificate:** a browser needs a publicly trusted certificate. The operator supplies the certificate and key files
  and the server reloads them when they change (decision D6). Whoever connects without naming the host is shown no
  certificate at all. A public certificate is published in Certificate
  Transparency logs, so the guest host name is public; a wildcard certificate keeps it out of the logs.
- **Media port:** the media server's UDP and TCP ports answer only ICE checks whose username belongs to a credential the
  chat server issued for an admitted participant. Anything else is dropped without a reply.

### 3.3 What a scanner sees

On the guest port: a TLS handshake that shows a certificate to whoever names the host, then a closed connection for every
request it can make.
No page, no login form, no error text, no product name, no version. On the media ports: no answer. On the staff port:
what it sees today, a handshake that demands a client certificate and closes. This is the property the lab proves from
outside (T370p): without a live gate, `openssl s_client` plus a hand-written HTTP/1.1 request ends with no response
bytes.

### 3.4 The host's way in

Staff never use the guest entrance to manage a meeting. The lobby (admit, decline, remove, close the link) stays in the
desktop app over the device connection. If staff also take part from a browser (decision D1), the desktop app asks the
server for a **host link**: single-use, valid 60 seconds, bound to that person and that meeting, opened straight in the
default browser by the app and never shown or copied. It admits its holder to the call's media under the staff
person's own name. It grants no lobby control and no other staff feature, so a host link that leaked inside its minute
would give media in one meeting and nothing else.

## 4. Scheduling and invitations

1. In Calendar, staff schedule a guest meeting as T370d already allows, then choose **Invite guests** and type the
   guests' email addresses and an optional message.
2. The app builds the invitation in `crewcraft-client-core::invitation`:
   - an **iCalendar file** (RFC 5545, `METHOD:REQUEST`): a `UID` that stays the same for the meeting's whole life, a
     `SEQUENCE` that follows the meeting's version, start and end in UTC (the server has no time zone database; every
     calendar app shows UTC times in the reader's own zone), the organizer, the guests as attendees asking for a reply,
     and the join link. The meeting's agenda is private to the room and is never put in an invitation; the organizer's
     message is;
   - an **email message** (RFC 5322 and MIME): a plain-text body with the time, the link and how joining works, and
     the iCalendar file as a `text/calendar; method=REQUEST` part that mail programs show as an invitation with
     Accept and Decline;
   - for a **cancelled or rescheduled** meeting, the same `UID` with a higher `SEQUENCE`, and `METHOD:CANCEL` for a
     cancellation, so the guests' calendars update the entry they already have.
3. Sending (decision D4): first version, the app saves the message as an `.eml` file, which holds the iCalendar file,
   and offers to open it in the organizer's mail program, so the organizer reviews and sends it from their own mailbox. Sending through
   the server's own SMTP relay is M4 work and can replace this later without changing the message.
4. Guests' replies (Accept, Decline) go to the organizer's mailbox as ordinary calendar replies. Reading them back into
   CrewCraft is M9.

The iCalendar writer is a small, reusable codec. It starts in `crewcraft-client-core`; `storytold/craft-libs` has had one
of its own since this plan was written, and taking that one is a pull request of its own (docs/CRAFT-LIBS.md).

## 5. The meeting helper for Windows and macOS

### 5.1 What a browser already does

Current browsers already give a guest camera and microphone choice, echo cancellation, noise suppression and screen
sharing of a window, a tab or a whole screen. A guest who is not a member of the organization has no use for presence
or a tray icon. So most of what a helper might add, a browser already has.

### 5.2 What a helper could add that a browser cannot

| Gap | How real it is |
|---|---|
| End-to-end encryption on a browser that has no encoded-transform interface | real for older or locked-down browsers; T370m measures how many |
| Screen sharing with system audio on macOS, or switching screens without asking again | modest; browsers are improving |
| Steady frame rate for a shared screen on a weak machine | measurable in the lab, not yet measured |
| Remote control of the guest's screen | **out of scope.** A meeting tool that can take control of a guest's machine widens what an attacker gets from one stolen link; organizations use a dedicated remote-support tool for that |

### 5.3 Recommendation

**Defer the helper** (decision D2): go live in the browser alone, and build the helper only for a gap the browser lab
actually measures. When it is built, it is the desktop app's own call stage packaged as a portable guest build, so it
waits for the native call stage (the rest of M7), and it reuses that code rather than being a second client.

### 5.4 Design, for when it is built

- **Runs without installing.** Windows: one signed `.exe`, run from wherever it was downloaded, as the current user, no
  administrator rights, no registry writes, no service, no autostart, no URL-scheme registration (that would be an
  install). macOS: a notarized `.app` inside a `.zip`, run from Downloads, no login item, no launch agent.
- **Leaves nothing behind**, with one honest exception: it keeps nothing on disk beyond a temporary folder it deletes
  on exit. macOS itself records the camera, microphone and screen-recording permissions the person grants, per app,
  and keeps those entries after the app is deleted; the helper cannot remove them, and its page says so.
- **Joining:** the guest page offers "Copy link for the helper"; the helper has a "Paste meeting link" button and reads
  the clipboard only when that button is pressed.
- **Updates:** no updater. The guest page serves the helper that matches the server's version, with its SHA-256 shown
  beside it; an older helper is refused at join and asked to download again.
- **Signing:** the Windows `.exe` is Authenticode-signed; the macOS app is signed with a Developer ID and notarized
  (section 8 counts them). The entry point is always the binary itself, never a script.
- **Soak:** every helper build runs on the maintainers' own machines for five days before any outside person receives
  it (24 hours only in an emergency the owner declares).

## 6. Milestones

Each milestone ends in something a person can run, and its `DONE_WHEN` is a shell command that exits 0 only when the
milestone is done.

| # | Milestone | Ends with |
|---|---|---|
| G0 | **Plan approved** | the owner has approved this plan and answered section 10 |
| G1 | **Building blocks** | the five tasks in section 7: gate tokens, join links, the iCalendar file, the email message, video forwarding |
| G2 | **A browser meeting on one machine** | the guest offer, key and event routes (T370k), the guest web client (T370l), SFrame in the browser (T370m) and the browser lab (T370n): two headless browsers, one staff and one guest, knock, are admitted and exchange audio and video through the real servers, encrypted end to end |
| G3 | **The public guest entrance** | the public listener mode with gate tokens, silent closes, dark when idle, budgets and certificate reload (T370p), ICE over TCP (T363d) |
| G4 | **Invite and join from the app** | Invite guests in the desktop app (T370r): schedule, save the invitation, open it in a calendar app, join by link from another network |
| G5 | **Internal soak** | five days of staff-only meetings on the organization's own server with the release build |
| G6 | **Owner review and go-live** | section 9 |
| H1 | **Helper (deferred by D2; only if the browser lab measures a gap)** | the portable helper on Windows and macOS, signed, soaked five days |

`DONE_WHEN`, per milestone:

```bash
# G0
grep -q '^Status: approved' docs/plans/EXTERNAL-MEETINGS.md
# G1
cargo test -p crewcraft-server-core --test t370g_guest_gate \
  && cargo test -p crewcraft-client-core --test t370j_join_link \
  && cargo test -p crewcraft-client-core --test t370h_meeting_ics \
  && cargo test -p crewcraft-client-core --test t370i_invitation_message \
  && cargo test -p crewcraft-media --test t363c_video_forwarding
# G2 (Safari on the macOS lab machine is still to come)
cargo xtask guest-web --out target/guest-page \
  && cargo run -p crewcraft-guest-web --example meet_lab -- target/guest-page target/meet-lab chromium firefox
# G3 (the probe runs from a machine outside the organization's network)
cargo test -p crewcraft-server --test t370p_public_guest_listener \
  && cargo test -p crewcraft-media --test t363d_ice_tcp \
  && cargo test -p crewcraft-server --test t370q_host_link \
  && tools/dark-probe.sh "$GUEST_HOST" "$GUEST_PORT"
# G4 (plus the manual checks of section 9, recorded)
cargo test -p crewcraft --test t370r_invite_guests
# G5 and G6: checks on the deploying organization's own records, which are not in this repository:
# a soak record with five consecutive days and no failed meeting, then the owner's written go-live approval.
grep -q '^soak: 5 days, 0 failed meetings' "$DEPLOYMENT_RECORDS/meet-soak.md"
grep -q '^go-live: approved by the owner' "$DEPLOYMENT_RECORDS/meet-go-live.md"
# H1, on Windows and on macOS
cargo test -p crewcraft-meet-helper --test t380a_portable && cargo xtask meet-lab --helper
```

## 7. The first tasks

Each is a folder under `tasks/` with `task.json` and `test.rs`, in the form [tasks/README.md](../../tasks/README.md)
describes. They are pure building blocks that need no decision from section 10, so they can start as soon as the plan
is approved:

| Task | Crate | Behaviour |
|---|---|---|
| T370g-guest-gate | `crewcraft-server-core` | mint and check gate tokens: right meeting, not expired, untampered, keyed, constant length, nothing of the code in them |
| T370j-join-link | `crewcraft-client-core` | build the `https://<host>/m/<gate>#<code>` link and read it back; refuse links that are not HTTPS, carry user info or a query, or lack a valid code |
| T370h-meeting-ics | `crewcraft-client-core` | the iCalendar invitation and cancellation: UTC times, stable UID, rising SEQUENCE, escaping, folding at 75 octets, no agenda, no header injection |
| T370i-invitation-message | `crewcraft-client-core` | the email message with the invitation: headers safe from injection, the code only in the body's link, the calendar part decoding to exactly the iCalendar file |
| T363c-video-forwarding | `crewcraft-media` | VP8 video and a screen share forwarded byte for byte within a call and never across, keyframe requests passed to the sender, a keyframe asked for when someone joins, frames treated as opaque ciphertext |

The open tasks' tests live only in their task folders until `tools/task.sh install` copies them into the tree, so the
gate does not compile them and stays green without stubs in the source (a `todo!()` stub would fail the gate's
`-D warnings`). Each task's first change adds the module its test names.

Later tasks, written as test-defined tasks once the G1 tasks land: T370k (guest offer, key and event routes), T370l
(guest web client), T370m (SFrame in the browser and guest keys), T370n (the lab with real browsers), T370p (public guest
listener), T363d (ICE over TCP), T370r (Invite guests in the app), T370s (the join window
that D5 chose, which a running call keeps open), and the helper's T380 series only if D2 is reopened.

**T370q (the host link and Join in browser, section 3.4) is put off.** Decision D1 chose it because staff had no other way to
take part. Since then the desktop app got its own call stage, with cameras and screen sharing, and guests are in it by name
(T370k2). Another way in for staff would be one more thing on the internet to guard. It comes back if the owner still wants
staff to join from a browser.

## 8. Cost and signatures

| Item | Cost |
|---|---|
| Media server, TURN-style relay, guest entrance | run on the organization's own server: no subscription, no outside service. ICE over TCP replaces a hosted relay |
| Guest certificate | free (any ACME certificate authority, or the operator's existing certificate tooling) |
| Bandwidth | the organization's own uplink (section 2.2) |
| Apple Developer Program | already paid yearly; notarization is included at no extra cost |
| Windows code signing | metered per signature, counted below |

Signatures, by path:

| Path | Signatures |
|---|---|
| Browser-only go-live (G0 to G6) | **0 new.** The guest client is WebAssembly served by the server, not a program installed on an endpoint. The server runs on the organization's own machine. The desktop app's new buttons ride its next release, which is signed or not as that release decides (the betas are unsigned today) |
| Helper, Windows (H1) | 1 per release candidate (the one `.exe`; the `.zip` is not signed). Expect about 4 during development (3 candidates and the final) and 1 more per fix after a soak. Every build is proven unsigned on a clean VM before it is signed |
| Helper, macOS (H1) | Developer ID signing is local and not metered; 1 notarization submission per candidate, included in the program fee |

## 9. The owner's review before go-live

No outside person receives a link until all of this is true, and the owner decides; an agent never does.

1. G1 to G5 are done, each with its `DONE_WHEN` output saved.
2. The owner walks the whole flow, on a release build, against the organization's own server, with a person
   outside the organization's network playing the guest:
   - schedule a guest meeting in the desktop app, choose Invite guests, read the saved message and send it from the owner's
     own mailbox;
   - the guest receives it, adds it to a calendar app (on Windows, on macOS and on a phone) and sees the right local time;
   - the guest opens the link in Chrome or Edge, in Firefox and in Safari, checks camera and microphone, knocks, and
     waits; the host sees the waiting count and admits;
   - both have audio and video, each shares a screen, the call shows it is encrypted end to end;
   - the host removes the guest, who loses media at once; a second guest is declined; the host closes the link and the
     link stops working; a cancelled meeting's update reaches the guest's calendar;
   - from outside the network, without the link, the guest host and the media ports show what section 3.3 says.
3. The owner confirms the decisions of section 10 still hold and reads the known limits as acceptable: no recording; guests'
   end-to-end keys vouched for by the server; meetings of up to 8; UTC times in the room's system lines.
4. The owner writes, in the deployment's go-live record, that the flow was reviewed and go-live is approved.

## 10. Decisions for the owner

Each has a recommended option first. **Decided 2026-12-03: the owner chose option A, the recommended one, for all nine.**
A decision is reopened only by the owner.

| # | Question | Options, recommended first |
|---|---|---|
| D1 | How does staff take part in the call? | **A. From the browser, by the host link (section 3.4), with the lobby still in the desktop app** (fastest: the browser already has camera, codecs and screen sharing). B. Wait for the native call stage in the desktop app (camera capture, a native video codec decision, rendering: the rest of M7, months). C. The full web client (M4) |
| D2 | The Windows and macOS helper | **A. Defer; build it only for a gap the browser lab measures, as a portable build of the native call stage.** B. Build it now (it then needs the native call stage first, so it delays go-live). C. Drop it |
| D3 | A guest's browser has no encoded-transform interface | **A. Refuse with a clear message naming browsers that work** (end-to-end encryption is never silently off). B. Allow the guest in with a visible "not end-to-end encrypted" notice that the host must accept for that meeting |
| D4 | Sending invitations | **A. The app saves the message and calendar file and opens the organizer's mail program; the organizer sends it.** B. The server sends through an SMTP relay (M4 work; one more credential on the server) |
| D5 | When can a guest link be used? | **A. From 15 minutes before the start until 60 minutes after the scheduled end, inside the link's lifetime.** B. Any time until the link expires (the behaviour before T370s) |
| D6 | The guest listener's certificate | **A. Operator-supplied files, reloaded when they change.** B. A built-in ACME client (more code on the internet-facing path) |
| D7 | Meeting size for the first version | **A. Up to 8, one screen share at a time.** B. Larger, which needs simulcast and renegotiation first |
| D8 | Guest page contact line | **A. A line of text the operator sets ("Questions? Call ..."), and no feedback form**, because guests are not signed in and anonymous forms attract abuse. B. No contact line |
| D9 | Dark when idle | **A. On: with no live guest link, every connection closes after the handshake.** B. Off |

MEETINGS.md's own three open questions (who may edit, when joining opens, UTC in system lines) still stand; D5 answers
the second one for guest meetings only.

## 11. Rules this plan follows

- Rust only (SPEC section 7): the guest web client is Rust compiled to WebAssembly. `wasm-bindgen`'s generated glue is
  generated, not handwritten. Any new dependency is checked against `deny.toml` in its own task, and any that compiles
  C or assembly gets a row in NON-RUST-DEPENDENCIES.md first. The browser's own WebRTC and codecs are part of the
  browser, not a dependency.
- Accessibility (AGENTS.md rule 21, docs/ACCESSIBILITY.md): the guest page is ordinary HTML elements built from Rust, so
  screen readers, keyboard focus and contrast work as on any page; the call stage announces arrivals and removals
  through a live region.
- Themes: the guest page has a Light, Auto and Dark switch in its header; Auto follows the device. The choice is a
  cookie the server reads to set the page's theme before the first paint, so no script runs first. It is the only
  cookie, and it holds no secret.
- Translations: every guest-facing string goes through the translation system with English as the key (rule 16).
- Names: features are described in our own words (rule 22): guest meetings, the lobby, the meeting helper.
- Nothing private in this repository: examples use `example.org` and documentation addresses.
