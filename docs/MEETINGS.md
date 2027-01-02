# Meetings and the calendar (design, task T370)

REQUIREMENTS.md section 2.5 says what meetings must do ("Guest meetings", "Staff-only meetings", "Calendar"), section
2.1 that a meeting edit is a system line, section 2.11 that creating, cancelling and editing a meeting is audited, and
section 3 what a meeting record holds. docs/CALLS.md built the calls a meeting runs on. This is the plan for meetings;
each slice lands as its own test-defined task.

## What a meeting is

A meeting is a **scheduled call in one room**. Staff meetings join or start the room's open staff call as
`CallStart` does (T360a1). The meeting adds a schedule, an audience, an edit version and a link to the calls it ran
on. T370c adds an exclusive call binding for guest meetings.

The record, kept by the chat server and rebuilt from its journal:

| Field | Meaning |
|---|---|
| `id` | A number the server gives, unique on the server. It is not a secret: it only works for members of the room. |
| `room` | The room the meeting belongs to. A meeting never moves to another room. |
| `owner` | Who scheduled it. |
| `audience` | `staff` or `guests`, fixed when the meeting is made. T370a creates staff meetings. T370c adds explicit guest creation. |
| `title` | 1 to 200 characters after trimming, no control characters. |
| `start_ms`, `duration` | The start in UTC milliseconds and a length of 1 to 1,440 minutes. |
| `agenda` | Plain text, 0 to 4,000 characters (a message's length). |
| `version` | 1 when made; every saved change (edit or cancel) adds one. |
| `cancelled` | Set by cancelling; a cancelled meeting never changes again. |
| `calls` | The calls joined through the meeting, open or ended. |

Times are UTC on the server. The server has no time zone database (chrono, default features off): a client turns its
own local work week into a UTC window and shows times in its own zone.

## Rules

- **Who.** Only members of the room see, schedule, edit, cancel or join its meetings. Scheduling, editing and
  cancelling need a member who may start a call (not a Guest-role member, not an archive room); editing and
  cancelling also need the meeting's owner or a room admin or owner. Joining needs any member, as joining a call does.
  Anything about a meeting in a room I am not in answers exactly like a meeting that does not exist.
- **Staff audience is the default and is permanent.** A meeting made without saying otherwise is `staff`: only room
  members join and it has no guest link. No request changes a meeting's audience, so a staff meeting never gains guest
  access, whatever settings change later. Guest meetings have their own creation request.
- **Version checks.** An edit or a cancel carries the version the client last saw. A stale version is a conflict
  (409 in REQUIREMENTS section 4's terms): nothing changes, and the client keeps its unsaved edits and asks the person
  to reload explicitly; it never resends on its own.
- **No change, no history.** An edit whose fields equal the saved ones (after trimming) succeeds at the same version
  and records nothing: no journal record, no system line, no audit entry. The version is checked first, so a stale
  no-change edit is still a conflict.
- **Started means frozen.** A meeting that has any call, open or ended, can no longer be edited, rescheduled or
  cancelled (422, not allowed). A meeting whose start time passed with nobody joining is still editable: rescheduling a
  meeting that did not happen is the common case.
- **Cancelling** sets `cancelled` and adds one to the version. A cancelled meeting cannot be joined, edited or
  cancelled again. It stays on record, and the calendar shows it marked cancelled.
- **Joining by id.** `MeetingJoin { meeting }` is enough: the server finds the room. A member joins the room's open
  call, or starts one if there is none (a video call; a Guest-role member can join an open call but not start one, as
  with `CallStart`), and that call is added to the meeting's `calls`. A meeting can be joined at any time before it is
  cancelled. Overlapping staff meetings can share the room's open staff call. A guest meeting follows the binding
  rules below.
- **Started on the spot** is scheduling a meeting that starts now, then joining it: two requests, no special case.
- **System lines**, built by the server from the record, never from client text, as `EventKind::MeetingLine`
  events: "scheduled a meeting: <title>, <start in UTC>, <duration>"; "edited the meeting: <title>, <start in UTC>,
  <duration>" (the 2.1 "meeting edited" line, also used for a reschedule); "cancelled the meeting: <title>". Like call
  lines they never count as unread. The call's own lines ("started a call", "call ended ...") are unchanged.
- **Audit.** Each schedule, saved edit and cancel is a journal record naming who, when and the meeting; that is the
  record 2.11 asks for. Copying those entries into the server's `audit.log` (T611l) is a later slice.
- **Concurrency.** Meeting changes run under the same server lock as every room change, so the version check, the
  started check and the change are one step; a join that links a call and an edit cannot both win.

## Calendar queries

`MeetingList { from_ms, to_ms }` answers every meeting in my rooms that overlaps the window (cancelled ones included,
marked), ordered by start then id. The window is at most 8 days, enough for a work week in any time zone, and at most
200 meetings come back, with a `more` flag when there are more (the client then narrows the window). The client makes
the window from its local Monday 00:00 to Saturday 00:00 with chrono; client-core has the helper.

## Wire (FEATURE_MEETINGS)

Behind the handshake feature bit `FEATURE_MEETINGS` (16384); a client that did not agree to it is never sent the new
frames and gets `Other` for a meeting line. Strings as elsewhere in `request` (`u16` length).

- Request 44 `MeetingSave`: `str room | u64 meeting (0 makes a new one) | u64 version (0 for new) | u64 start_ms | u16
  duration minutes | str title | str agenda`. Answered `Ok { cursor }` with the meeting's id, then one meetings frame
  holding the saved meeting.
- Request 45 `MeetingCancel`: `str room | u64 meeting | u64 version`. Answered `Ok { cursor }` with the new version.
- Request 46 `MeetingList`: `u64 from_ms | u64 to_ms`. Answered `Ok { cursor: n }`, then one meetings frame.
- Request 47 `MeetingJoin`: `u64 meeting`. Answered as `CallStart` is: `Ok { cursor }` with the call's id and, with
  `FEATURE_MEDIA`, the media frame.
- Follow frame 143, meetings: `u8 tag | u32 id | u8 more | u16 n | n × (u64 meeting | str room | u64 version | str
  owner | u8 audience (0 staff, 1 guests) | u64 start_ms | u16 duration | str title | str agenda | u8 state)`, state 0 scheduled,
  1 in progress (its call is open), 2 held (it had calls, none open), 3 cancelled.
- Request 116 `Attendance` (T557): `u64 meeting`, only with `more::ATTENDANCE`. Answered `Ok { cursor }` with the number of
  people, then frame 186 (`crates/proto/src/attendance.rs`).
- Request 117 `MeetingNotes` (T558): `u8 ask | u64 meeting | u64 version`, and to save `text` after it, only with
  `more::MEETING_NOTES`. Answered `Ok { cursor }` with the version of the notes, 0 when there are none. Reading them names
  the version the client has, and frame 187 follows only when they are another (`crates/proto/src/meeting_notes.rs`).
- Request 122 `MeetingRoles` (T566): `u64 meeting | act`, only with `more::MEETING_ROLES`: an act of `CallAct` about roles, or
  `Look`. Answered `Ok { cursor }` with the meeting, then frame 193 with the roles as they are then and whether the person
  may change them (`crates/proto/src/call_roles.rs`). A presenter who is not in the room, or the 65th, is `E_BAD_TEXT`.
- Request 123 `MeetingSeries` (T569): makes, looks for, changes or cancels meetings that repeat, only with
  `more::MEETING_SERIES`, and plans them anew from one of them on, only with `more::SERIES_PLANS` (T646). Answered `Ok { cursor }` with how many, then frame 194 with each one's number, version, start and
  how often there is one (`crates/proto/src/series.rs`).
- Request 124 `MeetingAnswers` (T570): says whether the person comes to one meeting or several of one room, asks how the
  meetings of a week stand, or who comes to one, only with `more::MEETING_ANSWERS`. Answered `Ok { cursor }`, then frame 195
  with the counts and the person's own answer for each meeting, or with everybody in the room and their answers
  (`crates/proto/src/answers.rs`). A meeting that is cancelled or over, or in an archived room, is `E_NOT_ALLOWED`. With
  `more::PROPOSED_TIMES` too (T647) it proposes another start for a meeting, or asks which are proposed for one or for those of a
  week, and frame 195 has who proposes what.
- Request 135 `Venues` (T648): lists the places to meet, changes them, books one for meetings, or tells which are free or booked,
  only with `more::VENUES`. Answered `Ok { cursor }`, then frame 202 (`crates/proto/src/venues.rs`). A place that is not there is
  `E_NO_SUCH_FILE`, one that is taken `E_CONFLICT`.
- Request 125 `FreeTimes` (T571): when the people of a room are taken in up to eight days, only with `more::FREE_TIMES`.
  Answered `Ok { cursor }` with how many people, then frame 196 with each one's working hours and the times they are taken
  (`crates/proto/src/free_times.rs`). Somebody who may not schedule in the room gets `E_NOT_ALLOWED`.
- Push 85 `MeetingLine`: `u64 meeting | u8 change (1 scheduled, 2 edited, 3 cancelled) | u64 version | str author | str
  text`, an event that advances the cursor, like `CallLine`. A client refreshes its agenda when it sees one.
- Errors: unknown meeting or not in its room, `E_NO_SUCH_MEETING` (14); stale version, `E_CONFLICT` (13); started or
  cancelled, or not allowed to change it, `E_NOT_ALLOWED` (3); a bad title, agenda, length or window, `E_BAD_TEXT` (4).
- Journal: one record tag, 40, with a kind byte inside (scheduled, edited, cancelled, call linked, notes saved, roles chosen, a series made, changed or cancelled, and answered), so meetings take one
  tag of the server's journal format.

## Staff-call media

A staff meeting uses the existing media credentials, `DropPerson` and `EndCall` events. The media server receives
no titles, agendas or schedules.

## Guest meetings and the lobby (T370c)

A staff member explicitly creates a `guests` meeting in a room where they can start a call. The server chooses a
link code from 15 random bytes (120 bits), encodes it as 24 unpadded Base32 characters, and returns it to the
creator once. It stores only a domain-separated digest. Creation also records the first name the creator
chooses to show guests. The name uses the same normalization and limits as a guest name. The creator chooses
an expiry 3 hours to 30 days after creation. The link is closed at that instant. The lobby defaults on.
Inside that time guests come in only around the meeting ([when guests can come in](#when-guests-can-come-in)).
The meeting owner or a room
admin or owner can change the lobby setting or close the link. Turning the lobby off requires confirmation of the
warning that new guests will enter directly. Existing waiting guests still need a decision.

- **Entrance.** A server-side trait takes typed lookup, knock, status and media requests. T370c calls it in
  process. A future transport supplies the verified peer address, while the server supplies the time and
  generates secrets. Lookup reveals only the meeting title and the first name chosen for guests. Knock
  normalizes the name, removes control and bidirectional-override characters, and accepts 1–60 characters after trimming. The
  server allocates an opaque guest ID and returns a fresh 32-byte bearer once. Status and media require the
  matching meeting and bearer. The guest can read their own state. Guests have no room membership, staff session
  or access to the room API.
- **State.** Each guest record contains its meeting, ID, display name, bearer digest with a separate domain from
  link codes, state and revision. A knock starts in `waiting`, or in `admitted` when the lobby is off. Staff
  with current call-start permission can admit or decline a waiting guest, or remove an admitted guest.
  Declined and removed are terminal. Bound waiting guests to 25 by default and retained guests to 64 per
  meeting. Lookup, knock and status have per-address limits and bounded limiter storage. Only an abuse
  investigation needs source addresses. Secrets stay out of journal data, audit entries and debug output.
- **Call binding.** A staff member explicitly joins the guest meeting by ID to start or join its open call.
  That call belongs to this guest meeting alone, within the existing one-open-call room limit. An ordinary
  call or a different meeting cannot reuse it. A join fails while an incompatible call is open. Guests never
  start calls. The binding survives replay and excludes the call from both missed-call projections.
- **Media.** A waiting guest may be admitted before a call opens. A media request succeeds only for a currently
  admitted guest, a live link and the open call bound to the same meeting. The trusted entrance gets a
  short-lived, single-use credential for that room, call and media server, with an opaque `guest:<id>`
  identity and a separate display label ending in `(guest)`. Its validity ends before the link expires. The
  credential stays in the trusted relay. A future live adapter must check authority at relay time and prevent
  a queued offer from succeeding after removal, expiry or cancellation. It must also enforce expiry on
  connected guests and reconcile drops after a restart or control-link outage before accepting offers.
- **Decisions and closure.** The journal records the actor, time and decision. A server-built, non-unread
  system line shows admission, decline, removal, automatic admission or link closure in the staff room. A
  closed link declines all waiting guests and removes all admitted guests in one operation. Closing the
  link works after a call starts and leaves the staff call running. Cancelling an unstarted guest meeting
  closes its schedule and link in the same journal operation. The expiry sweep uses the same closure
  transition, while entry refuses an expired link immediately. After the durable write, removal and closure
  enqueue the existing `DropPerson` for each affected guest on the bound open call. Replay uses the recorded
  decisions and times.

The staff API negotiates feature 65536 alongside `FEATURE_MEETINGS`. Clients without the guest feature see
only staff entries in their calendar and cannot join guest meetings. Request 50 creates a guest meeting or
updates its lobby setting. Request 51 closes a link, 52 lists the lobby, and 53 applies a decision. Updates
carry the last observed revision. Follow 145 gives the correlated result or bounded lobby snapshot. Only a
successful creation returns the code. Push 87 gives staff the current room waiting count and lobby revision
on Sync, including unchanged room cursors and zero waiting. The room history records committed decisions
separately from that count. Guests use typed in-process messages. Errors 18 and 19 cover unknown guest
records and unavailable links. Journal family 42 records guest operations and replays the same transitions
and call binding. Staff operations keep journal family 40 and the existing wire contract.

## Browser guest lobby (planned lab contract)

The initial listener serves a lobby on loopback when explicitly configured. It uses a dedicated
HTTPS identity, listener and configuration section. Its certificate covers the configured host
and chains to a lab trust root. An absent section starts no guest socket.
A lab address must be loopback. The staff port keeps its existing certificate and sign-in checks.
The lobby shares only the typed guest entrance and the room journal with the staff service.

In a synthetic data directory, set `listen` and `host` under `[guest-lab]` in `guest-lab.toml`.
Use a loopback address and `localhost` or the literal listener address as the host. Put the
dedicated certificate in `guest-lab.pem` and its private key in the owner-only
`guest-lab-key.pem`. Startup reports the bound lab address before serving.

`GET /guest/` is [the guest's page](#the-guests-page) when `page` is set in that section, the folder that
`cargo xtask guest-web` made, relative to the data directory. Otherwise it is a short static page, and only the API is there.
Codes and proofs stay out of URLs, cookies, browser storage, logs and telemetry.

| JSON request | Body and authentication | Successful response |
|---|---|---|
| `POST /v1/guest/lookup` | `{code}` using the existing 24-character Base32 invite | `200 {title, hostName}`, and while the meeting is not open yet `opens: {atMs, inMs}`: the time, and how long that is from now |
| `POST /v1/guest/knock` | `{code, name}` using the existing typed name rules | `201 {proof, state}` |
| `POST /v1/guest/status` | `{}` and `Authorization: Bearer <proof>` | `200 {state}` for this guest |
| `POST /v1/guest/leave` | `{}` and `Authorization: Bearer <proof>` | `204` after recording a leave, including a repeated authenticated leave on a live link |
| `POST /v1/guest/offer` | `{offer}`, a WebRTC offer, and the proof | `200 {answer}` from the media server ([below](#guests-in-the-call)) |
| `POST /v1/guest/key` | `{key}`, 32 bytes, and the proof | `204`; the guest is in the call |
| `POST /v1/guest/seal` | `{keys: [{to, kid, sealed}]}`, at most 64, and the proof | `204` |
| `POST /v1/guest/events` | `{cursor}`, the last answer's or empty, and the proof | `200 {cursor, state, me, call}` when there is news, or after 25 seconds |

`proof` encodes the big-endian 64-bit meeting ID, the 64-bit guest ID, and the existing 32-byte
bearer in unpadded Base64url. Its 64-character encoding is canonical. The typed authority verifies
the proof against the exact meeting and guest, compares the bearer digest in constant time, and
expires authority at link closure. Status returns `waiting`, `admitted`, `declined` or `removed`.
An admitted status authorizes no staff features. Media credentials never reach the guest: the server uses them for the offer.

Leave is a guest-authorized, durable transition for that guest alone. Waiting becomes declined and
admitted becomes removed. A terminal guest remains terminal. A successful write updates the staff
lobby and, where relevant, uses the existing removal event. The new journal transition requires
replay tests for older records and repeated leave without a second journal write. For a lab
rollback, reopen the saved pre-change checkpoint with the old binary. Later synthetic writes
remain in the upgraded lab journal.
Knock is submitted once per user action. If its answer is lost, the page shows that the outcome is
unknown and avoids an automatic duplicate request.

Every request checks the configured HTTP host. The JSON POSTs also require the configured origin.
They use `application/json`, exact paths, and a fixed set of fields with no duplicates. The
listener omits CORS response headers. Apply a direct-address and global connection budget before
TLS and allow at most 64 concurrent connections. Give the handshake, the HTTP request and its answer
separate absolute five-second deadlines. The HTTP header budget is 8 KiB and 32 fields.
Require one decimal Content-Length on POST and at most 4 KiB of JSON, 64 KiB for an offer and 16 KiB for
sealed keys. Reject repeated Host,
Origin, Authorization or Content-Type, ambiguous framing, transfer codings, Expect, upgrades
and already-buffered trailing request bytes. Close after the first response.

Keep API replies within 2 KiB, or 256 KiB for `offer` and `events`, and static assets bounded. The existing typed per-address and
global limits use the direct socket address. Browser polling of `status` runs at intervals of at
least five seconds and backs off after rate limits; `events` replaces it once the call is wanted. Ignore forwarding headers.

A fixed error body accompanies each status. Use `404` for unknown, invalid, expired or closed
invites and missing, mismatched or expired proof. Malformed request framing or JSON uses `400`.
Headers or bodies above budget use `431` or `413`. Resource-independent limits can return `429`
with a fixed `Retry-After`. Ineligible and full lobbies use the same refusal shape. Credentials
and staff data never appear in errors. All replies are `Cache-Control: no-store`. The page uses
a same-origin content security policy. Its policy blocks native form submission, framing and base
URL overrides, and it sends no referrer. It lets WebAssembly run (`wasm-unsafe-eval`), and no script in the page itself.

Reuse rustls, the already locked `serde_json`, and the existing workspace `subtle`. The proposed
optional request-head parser is [httparse 1.10.1](https://github.com/seanmonstar/httparse), licensed
MIT OR Apache-2.0. Check the pinned release and locked graph with the repository dependency audit
before implementation. Framing follows the fixed-length subset described in
[RFC 9112 section 6](https://www.rfc-editor.org/rfc/rfc9112.html#section-6).

### The entrance that faces the internet

The lab above listens on loopback only. `guests.toml` in the data directory turns on the same listener for a network (task
T370p; [SERVER.md](SERVER.md#let-guests-in-from-the-internet) says how to set it up). There, every address begins with
`/m/<gate>`, as the link of an invitation does ([plan](plans/EXTERNAL-MEETINGS.md), section 3): the page is at `/m/<gate>`,
and `/m/<gate>/v1/guest/lookup` and the others are the routes above.

- **Without a gate there is no answer.** A gate is made by this server for one meeting and says when the link ends. A
  request whose first line has none, a made-up one, or one of a link that is closed, cancelled or over ends the connection
  with no byte. Only behind a good gate is there an error message.
- **Dark when idle.** While no guest link of the server leads to a meeting that is open or still to come, a connection ends after the TLS handshake, before it can
  ask anything.
- **The certificate** is shown only to a client that names the host. The server looks at its files once a minute and takes
  a new certificate without a restart. One that does not fit its key or the host is not taken, and the one before stays.
- **Places.** Whoever has shown no gate takes no place from a guest. One address holds a share of the places at most.
- **Nothing is kept.** Every answer is `no-store`, also the page's files, because their addresses have the gate in them.
- `guest-gate.key`, made at the first start, makes the gates. Without it, or with another, every link sent out so far is
  turned away.

### When guests can come in

**Built (T370s, decision D5 of the [plan](plans/EXTERNAL-MEETINGS.md)).** From 15 minutes before the start of the meeting until
60 minutes after its scheduled end, and while its call runs, however early or late that is. Never after the link expires.

- Who opens the link earlier sees the meeting's title, the host's name and when it opens, in their own time. The page looks
  again once a minute and when it is time, and goes on by itself. Asking to be let in earlier is refused.
- Afterwards the link leads nowhere: the entrance that faces the internet does not answer at all, and a guest who still
  waits is told that the meeting is closed, or that it cannot be reached. A guest in a running call stays in it.
- Colleagues join as before, at any time, and still see and end the lobby. If one starts the call early, guests can come in.
- The app and the command line do not make a guest meeting that ends after its link expires.

### Inviting guests

**Built (T370r).** On a server with that entrance, whoever schedules a guest meeting sees its link in the lobby right
after, in place of the bare code, with Copy guest link and Hide guest link. Under it is Invite guests:

- **Save invitation** writes an email (`Invitation <title>.eml`) with the addresses and the message typed there, the link,
  and the calendar entry, which mail programs show with Accept and Decline. The app offers to open it, on a phone to share
  it. The person looks at it in their own mail program and sends it from there: CrewCraft sends nothing itself.
- **Copy invitation** copies the text alone, for mail that is written in a browser, or for any other message.
- The text gives the time where the organizer is, how far that is from UTC, and the time in UTC. The calendar entry shows
  each guest their own time. The agenda is the room's own and is in neither.
- **The link is shown once**, as the code was. The server keeps only a digest of the code, so it cannot make the link
  again. Hiding it, closing the lobby or closing the guest link ends the inviting. Whoever kept the link can still write an
  invitation with it on the command line (`meeting invite`).
- Only staff who may see the lobby are told where a link leads, and only while it is open. The server announces this
  (`more::GUEST_LINKS`) only when it has the entrance; without one the app shows the code, as before.

**What it cannot do yet:** write to the guests when the meeting moves or is cancelled. The app does not keep whom it wrote
to, so the organizer tells them.

### Guests in the call

A guest who was let in may be in the call that a colleague started for the meeting (task T370k). They publish a call key
of their own, made for this visit, and from then on both sides do what two apps do: seal the sender key to everybody who
published one, and change it when somebody goes (CALLS.md "Audio and video"). `events` tells a guest all they need for it:

- `state`, as `status` gives it, and `me`, who they are in the call;
- `call`, once there is one: its `id`, whether it has `video`, the guest's own `key` as the server has it, the other
  `people` (`{id, name, key}`) and the sender `keys` sealed to the guest (`{from, kid, sealed}`).

An answer always holds everything, so a lost one loses nothing. `cursor` stands for what was told: the server answers at
once when that is no longer how things are, and otherwise waits up to 25 seconds for news. A guest who has `key: null`
publishes theirs, also after a restart of the server.

**No address of a colleague reaches a guest.** In `id`, `from` and `to` a colleague goes by their call key in hexadecimal,
and that name stands for the sender in what a key is sealed to a guest under. As a name the guest sees what the meeting
says of its host, and for others what stands before the @ in their address, as words: Ana Van Dijk.

Colleagues see a guest by the name they gave after the word "Guest", which stays when a long name is cut short, so
that no guest passes for one of them: in the number of people in the call, in the list of the call's window, on
pictures, in who speaks and shares a screen, and in `who` of `crewcraft lab call` (task T370k2). The app gets the
names with `Push::CallGuests`, which follows `CallState` in a guest meeting's call. An app from before counts
colleagues only. Raised hands, reactions, the spotlight and who may present are for colleagues; the server knows no
guest in them.

A guest never keeps a call open: it ends when the last colleague leaves. One who has not asked for 75 seconds is out of
the call and may come back. Whoever leaves, is removed or falls silent, or whose link closes, loses their key and every
key sealed to them at once, and the media server drops them.

An offer that the media server cannot take answers `400`, a full call `409`, and a server without media `503`.

### The guest's page

Whoever opens the invitation link gets a page and nothing to install (`apps/crewcraft-guest-web`, tasks T370l and
T370m): the meeting's name and its host, their own camera and microphone to try first, a name to give, then waiting to be
let in, and the call with everybody's pictures, who speaks, and buttons to mute, to turn the camera on or off, to share
the screen and to leave. It is Rust compiled for the browser, with no JavaScript written by hand (SPEC.md section 7), and
loads some 150 KB. It has CrewCraft's own colors, light or dark as the device or as chosen.

- **The code** stands behind the `#` of the link, which a browser does not send. The page takes it out of the address at
  once, and only the page's memory holds it and the proof. Without a link, the code can be typed.
- **Encryption.** Sound and pictures are encrypted in the browser with the code the apps use (`crates/call-crypto`), before
  they reach the connection ([CALLS.md](CALLS.md)). A browser that cannot do that is told so and gets no further
  (decision D3 in the [plan](plans/EXTERNAL-MEETINGS.md)): there is no call without it.
- **What a guest gets:** up to seven cameras, one shared screen and seven voices.
- **Asking again.** A request that got no answer is made again, later each time, except a knock: nobody knows whether
  the server heard it, so the guest decides. A connection that broke is made anew.
- **Doing something else meanwhile.** The browser's tab says how it stands ("Waiting: Planning"), and two short notes
  tell the guest that they were let in.
- **Leaving.** Closing the page is leaving. Going back to it in the browser's history starts from the beginning.
- **What it cannot do yet:** say that somebody's picture has no room on the way to others (a browser cannot send the
  marks of CALLS.md), raise a hand, react, or speak another language than English.

`cargo xtask guest-web --out <folder>` builds the page ([RELEASE.md](RELEASE.md#the-guests-page)). The server reads the
folder when it starts. It serves the files under an address that has their hash in it, so that browsers keep them and
never mix two versions.

**The lab with real browsers (T370n).** `cargo run -p crewcraft-guest-web --example meet_lab -- <page folder> <folder for
pictures> chromium firefox` starts a chat server's guest entrance and a media server on this computer, lets a colleague
into a call, and has each browser named go through a visit as a person would, with made-up cameras and microphones: knock,
be let in, see, hear, be seen and be heard, turn the camera off and on, share a screen, leave, come back, close the page.
It says what worked, keeps pictures of every step, and ends with `failed: 0`. It needs `chromedriver` with Chromium, or
`firefox-esr`, and for Firefox a sound server (`pulseaudio` with `module-null-sink` will do). It is not part of the gate,
which has no browsers.

### Acceptance

Lab acceptance runs the actual server on isolated listeners with synthetic state. It proves lookup,
knock, scoped status and leave, with durable replay and unchanged staff authorization. It also
exercises wrong proof, expired and closed invites, equivalent refusal bodies, oversize and malformed
requests, deadline and rate limits, and a certless request to the staff endpoint receiving no
application data. A local browser check can reuse the owned browser runner when available.

## Slices

1. **T370a, server-side staff meetings (this design's first slice).** The wire above in `crates/proto`, journal-backed
   records and the rules in `crates/server-core`, the network server's wiring, and the `crates/client-core` API
   (requests, the meetings frame, `MeetingLine`, the work-week window helper). No desktop UI.
   **Built (T370a).** `crewcraft_proto::meeting` (the record, the meetings frame, the limits), the four requests and
   `MeetingLine`; `crewcraft_server_core::meetings` (records under journal tag 40, the rules above, replay);
   `connection` answers the requests behind `FEATURE_MEETINGS`, which the network server announces;
   `crewcraft_client_core::calendar::work_week` and the `Meetings` and `MeetingLine` client events. Audit entries in
   `audit.log` and the app are not part of it.
2. **T370b, the calendar in the app.** The work-week agenda, the schedule and edit form (unsaved edits kept on a failed
   save, the conflict notice with an explicit reload), join buttons, start now.
   **Built (T370b).** The app bar's Calendar (and a Calendar button on the phone) shows a week's meetings in my
   rooms, Monday to Sunday, so that a meeting at the weekend is found too, with Previous week, This week and Next
   week (`crates/desktop-ui/src/calendar.rs`; the worker in `apps/crewcraft/src/worker.rs`). Cancelled meetings are marked
   "(cancelled)" and offer nothing; Edit and Cancel are offered only before a meeting's first call, and Cancel asks
   first. The form takes the start as `YYYY-MM-DD HH:MM` and checks every field before sending. A refused save
   keeps what was typed; a conflict disables Save until Reload, which shows the meeting as it is now. Start now
   schedules a meeting that starts now and joins it. Since T511 the week and every time are in the time zone of the
   person's computer or phone (`calendar::week_here`); a window without a clock shows UTC and says so. Since
   T370b2 the open calendar reads its week again when a meeting line arrives in a room the app follows, and meeting
   lines show in the room between messages, like call lines.
3. **T370c, guest meetings and the lobby.** Staff requests, lobby counts, journal replay, in-process guest
   entrance and staff client-core API. Test expiry, waiting and direct admission, decline, media isolation and
   removal, link closure, staff-only privacy and restart. Browser ingress, live guest media transport and export
   to `audit.log` are later slices.
   The server exposes the typed entrance from `crewcraft_server_core::guests`. Staff clients can manage the
   lobby through `crewcraft_client_core::guest::GuestRequest`. The staff UI still negotiates only the features
   it supports. The T370c test drives enrolled staff sessions and checks media drops against the in-process
   media server.
4. **T370d, the staff lobby in the app.** Staff can schedule a guest meeting in Calendar and copy its code
   when it is created. If creation finishes after the form closes, the app confirms the meeting was created.
   Staff can close its guest link from Calendar and schedule another meeting to get a new code. Since T370r it shows the
   whole link on a server that guests can reach (Inviting guests, above).
   The Lobby button displays confirmed guest state and actions for the selected meeting.
   Closing the link and allowing new guests to enter directly require confirmation. A changed revision calls
   for a fresh read and a fresh decision. Disconnect and loss of room access clear the roster and code.

   Negotiated room Sync consumes a fresh waiting count even if the timeline cursor is unchanged. The first
   positive lobby revision for a room is a quiet baseline, which can include arrivals since the link was created.
   Later observed increases in an unmuted room update the accessible status line and request attention from an
   unfocused desktop window where supported. The count can combine several arrivals into one notice. Browser
   guest entry and audible ringing are separate work.

## A meeting in another calendar (T532)

**Built.** Save as a calendar file, at a meeting that is still to come or in progress, writes an iCalendar file (RFC 5545)
for a calendar the person keeps elsewhere: on a computer a new file in their Downloads folder, which the app offers to open
or to show in its folder; on a phone the file goes to the phone's own way of keeping or sharing one. It has the title, the
start and end in UTC, the room's name as the place, and the agenda, which the member can read anyway. It names nobody, asks
nobody for an answer, and holds no guest link or code.

The file is a copy. When the meeting changes, the copy does not; on a computer the app says so when it saves one. A new file of the
same meeting has the same id and a higher sequence number, by which a calendar can tell that it replaces the entry it has.

`crewcraft_client_core::invitation::entry` writes the text and `apps/crewcraft/src/meeting_file.rs` the file. Files of this
kind that somebody sent in a room are still not opened by the app; only one it wrote itself is (`View::OpenOwn`).

Reading calendar files, subscriptions and CalDAV are not built.

## Who came to a meeting (T557)

**Built.** Who came to, at a meeting that is in progress or was held, opens a page of the Calendar with everybody who came:
when they came, when they left and how long they were there. It counts all calls of the meeting together, and the time
somebody was out in between is not in how long they were there. A guest is there from when they were let in, at the
earliest when the first person of the room joined, until they left, were removed or the meeting's last call ended. Everybody
in the meeting's room can read it: the room's history names the same people.

`crates/server-core/src/attendance.rs` works it out from the records of calls and lobbies that the server kept before, so
it also covers meetings that were held before the server was updated. Heartbeats are not in those records. When a server
stops during a call and somebody does not come back to it, their last stay therefore counts from when they joined to
that same moment.

Save as a file for a spreadsheet writes the list as comma-separated values with a row for each person: name, whether they are a
guest, came, left, and whole minutes. Guests choose their own names. One that begins as a formula does gets an apostrophe before it, which
makes it plain text.

## The notes of a meeting (T558)

**Built.** Notes of, at every meeting that is not cancelled, opens a page of the Calendar with one plain text of up to 16 KiB
that everybody in the meeting's room writes. A guest of the room can read it and not write, and so can everybody when the
room is archived. The first save puts a line in the room, so that people learn of the notes; later ones do not.

Whoever saves says which version their text took the place of. When somebody else saved since, the server changes nothing
and answers `E_CONFLICT`. The client then reads the newer text, puts the two together by lines (`crates/ui-model/src/notes.rs`)
and saves again. Where both changed the same lines, both versions of those lines are in the notes, theirs first, and the
page says so. The server never decides whose words are lost. It keeps the last text, with who saved it and when; the
earlier ones are in its journal and are not shown.

While the page is open the app asks every three seconds whether there is a newer version. A change by somebody else shows
at once when the person has nothing unsaved, and is announced otherwise; it never changes the text under their hands.
Leaving the page or the calendar saves it, and the page closes when the server has it. When it could not be saved, the
page and its words stay, also behind the closed calendar, until the person saves or discards them or signs out.

## Who will present in a meeting (T566)

**Built.** Presenters of, at a meeting that nobody has joined yet, opens a page of the Calendar on which speaking, showing a
camera and sharing a screen are each left to everybody or to presenters, and on which presenters are picked from the people
of the room. Whoever called the meeting and the admins of the room choose. Everybody else in the room reads it.

The meeting's call begins with these roles (`crates/server-core/src/meeting_roles.rs`), and every later call of the same
meeting does too. What they do in the call, and how the media server enforces them, is in docs/CALLS.md (T565).

- **Whoever comes first does not lead such a call.** In other calls the person who started it does. Here that would be
  anybody who came early, and they could let everybody speak. Whoever called the meeting and the admins of the room lead it.
- From the first call on, the roles are changed in the call, for that call.
- A call that was already open in the room gets them when the first person joins it through the meeting, unless somebody
  chose roles in it before.
- A guest is never a presenter.
- A meeting's call is the room's, so while nobody has joined through the meeting, a call started in the room has no roles.

## Meetings that repeat (T569)

**Built.** A new meeting can be every day, weekday, week, two weeks or month until a last day, a year from now at most. The
form of the Calendar says how many meetings that makes and when the last one is. A row of the week says "every week".

Each of them is a meeting like any other, with its own number, version, call, notes and presenters, and can be changed,
cancelled or joined alone. What makes them a series is that the server remembers which were made together and how often. So
there is no rule to work out later, and no exceptions to it: a meeting that was moved is simply at another time.

- The app works out the times, in the time zone of whoever schedules, because the server has none. "Every Monday at 8" stays
  at 8 there when the clocks change. In a short month, a meeting on the 31st is on the last day.
- Edit and Cancel ask whether only this meeting is meant or also those after it in the series. Those that somebody has joined,
  or that are cancelled, are left out. All that are changed get the same title, length and agenda, and move by as much as
  the one in the form.
- Several are changed or cancelled together or not at all: if one was changed meanwhile, that is a conflict as for one meeting.
- The room gets one line for all of them, and the journal one record (kinds 7, 8 and 9 of the meeting record).
- A series has 2 to 367 meetings. People who may schedule one meeting may schedule a series.

An app without `more::MEETING_SERIES` shows them as ordinary meetings.

### When a series changes (T646)

**Built.** When a change is also of the meetings after one, the form shows how often there is one and the last day, as they are.
Either can be changed, and the last meeting of a series can go on the same way. Before Save, the form says how many then stay, are
cancelled and are new.

- As often as before, until another day: those after the new last day are cancelled, or there are more after the last one.
  Nothing else changes, so a meeting that was moved stays where it is and one that was cancelled does not come back.
- More or less often: the meetings that are at one of the new times stay, with their notes, answers and presenters. The others
  are cancelled, and there is a new one at each time that has none.
- Everything happens together or not at all, as one line in the room and one record in the journal (kind 11 of the meeting
  record). The new ones belong to the same series and are called by whoever called the others.
- The app works out the times, as for a new series.

"Those after it" are the ones that begin later, also when one of them was moved.

Save and those after it as a calendar file writes one file with an entry for each. They are not written as a repeating
entry, because each can be moved, changed or cancelled alone, and keeps the id that it has in a file of its own.

An app or server without `more::SERIES_PLANS` can still move, change and cancel those after a meeting.

**Not yet:** presenters or notes for all of them at once, and guest meetings that repeat.

## Whether people come (T570)

**Built.** Everybody in a meeting's room is asked, and can answer yes, maybe or no, or take the answer back, until the meeting
is over. A row of the week says "You have not answered. 3 yes, 1 no.", and "Answers for ..." opens a page with everybody in the
room and what they said, on which the person answers too.

- An answer is for the time that the meeting had. When the meeting is moved, everybody is asked again; when only its title,
  length or agenda changes, the answers stay. Moved back, the earlier answers hold again, unless somebody answered in between.
- Whoever called the meeting comes, unless they say otherwise.
- Only people who are in the room now count. Everybody in the room can read the answers. Guests who come by a link are
  not asked.
- For a meeting that repeats, the page offers to say the same for those after it. Several are answered together or not at all.
- An answer posts nothing in the room and does not change the meeting's version, so it is never in the way of an edit. The
  journal gets one record (kind 10 of the meeting record), none when nothing changes.

**Not yet:** a notice to whoever called the meeting (an answer shows when somebody looks at the week or the page again) and
answering from the line in the room.

## Another time for a meeting (T647)

**Built.** Whoever cannot come at the time of a meeting writes another start on the page of its answers. The row of the week then
says "2 people propose another time.", and the page lists each time with who proposed it. Whoever called the meeting has a button
there, "Move it to 2026-11-27 10:30", which opens the form with that start: nothing changes until it is saved, and everybody is
then asked again.

- One start for each person, still to come and within a year. A new one takes the place of the one before, and it can be taken
  back. Everybody in the room may propose, as they may answer, except whoever called the meeting. An admin of the room, who may
  change the meeting too, does that with Edit.
- A proposal is for the time that the meeting had, as an answer is. When the meeting is moved, cancelled or joined, or the
  proposed time has passed, it is not listed any more.
- The room gets a line, "proposed another time for the meeting: Round", for the first time somebody proposes, and none when
  they change their mind. The line does not say the time. Like other lines about meetings it does not count as unread.
- The journal gets one record (kind 12 of the meeting record), none when nothing changes. Exports have the proposals (`proposed`).

**Not yet:** one proposal for several meetings that repeat, and a notice to whoever called the meeting.

## Places to meet (T648)

**Built.** The server has a list of places to meet, such as the meeting rooms of an office. An administrator keeps it, under
"Places to meet" in the Calendar or from the command line: each has a name and, if somebody knows, how many seats. Whoever may
change a meeting books one for it with "Place for (its title)". The page says of each place whether it is free then, and for a
meeting that repeats it can book for those after it too. The week says "Place: North room" to everybody in the meeting's room.

- A place has one meeting at a time. One may begin when the other ends. Who asks first has it; the other is told that it is taken.
- For several meetings a place is booked at each time at which it is free, and the page says for how many that is. The others
  stay as they were.
- When a meeting is moved, its place goes along if it is free at the new time. Otherwise the meeting has none, and the room is
  told. A cancelled meeting gives its place back. Meetings that a series gets when it goes on differently are where its first one is.
- The room gets a line when a place is booked or given back, and none when it only goes along.
- Everybody with an account reads the list and how many meetings to come each place has, but not which ones, or whose.
- Removing a place takes it from the meetings that have it. The question before that says how many are still to come.
- At most 200 places, whose names differ by more than capital letters.
- A calendar file names the place before the room, and exports have it (`place`).
- The journal gets a record of its own for each change of the list (tag 94) and one for each booking (kind 13 of the meeting
  record), with who did it.

**Not yet:** choosing the place in the form of a new meeting, the day of a place on one page, and changes of the list in the audit
log.

## A time that suits everybody (T571)

**Built.** **Find a time** in the form of the Calendar offers up to six times in the seven days from the start on, the best
first, and says how it stands at the time that is written in the form: "Friday 2026-11-27 09:00: bo@example.org busy." Choosing
an offer writes it into the form. The meeting that is being changed does not count.

- Somebody is busy when they said yes to another meeting or called it, or are out of office, and perhaps busy when they said
  maybe or have not answered. Whoever said no is free.
- Others are told only that somebody is busy, and when: not by what, nor in which room, nor how many meetings follow each
  other. Whoever may schedule meetings in a room can look at the people of that room, and at nobody else.
- Times are offered at full and half hours in the working hours of whoever schedules (Monday to Friday from 8 to 17 if they
  gave none), one in the morning and one in the afternoon of a day. First come those when the fewest are busy, then those when
  the fewest do not work or are perhaps busy.
- The server tells when people are taken and when they work; the app works out the times, because the server has no time
  zones. It keeps nothing for this and journals nothing.
- For a meeting that repeats, only the first is looked at.

**Not yet:** a picture of everybody's day beside each other, leaving out people who need not come, and
offering only times at which a place to meet is free.

## From the command line (T531)

The development client `crewcraft lab chat` does what the calendar and the lobby do (`apps/crewcraft/src/meeting_commands.rs`).
Starts are written and shown as `YYYY-MM-DD HH:MM` in the time zone of the computer.

- `meetings` lists this week's meetings in all the person's rooms, and `meetings 1` or `meetings -1` those of the next week
  or the one before. A meeting is shown as `<number>.<version>`.
- `meeting new <start> <minutes> <title> | <agenda>` schedules one in the room. `meeting change <number.version>` and the
  same words gives every field anew, so a change without an agenda takes the agenda away. `meeting cancel <number.version>`
  cancels. The version is the one the person saw: a change of a meeting that somebody changed since is refused.
- `meeting file <number.version> <weeks> <folder>` saves a meeting as a calendar file (T532). `<weeks>` says which week it
  is in, as for `meetings`; without it that is this week, and without a folder the file goes to Downloads.
- `meeting attendance <number.version>` tells who came to a meeting (T557). With `file` after it, and a folder or nothing for
  Downloads, it is saved as a file for a spreadsheet.
- `meeting every week until 2027-03-31 2027-01-04 08:00 30 Round | News` schedules one every week until that day, or for a year
  without `until` (T569); `day`, `weekday`, `2weeks` and `month` are the other choices. `meeting change-following` and
  `meeting cancel-following` with a number as `meetings` shows it are of that meeting and those after it.
- `meeting repeat-following 12.1 2weeks until 2027-06-30 2027-01-18 08:00 30 Round | News` lets that meeting and those after it go on
  that often until that day (T646), and says how many stay, are cancelled and are new.
- `meeting file-following <number.version> <weeks> <folder>` saves that meeting and those after it as one calendar file.
- `meeting times 30` offers times for a meeting of 30 minutes in this room (T571), and `meeting times 30 2027-01-04` those from
  that day on.
- `meeting answer <number.version> yes`, `maybe`, `no` or `none` says whether you come to a meeting (T570), `meeting answer-following`
  the same for it and those after it. `meeting answers <number.version>` tells who comes, and `meetings` how it stands for each.
- `meeting propose <number.version> 2027-01-05 09:00` proposes another start for a meeting (T647), and `none` in its place takes it
  back. `meeting answers` lists the proposed times.
- `meeting places` lists the places to meet (T648). An administrator adds one with `meeting places add North room | 8`, where the
  seats can be left out, and has `change <number> <name> [| <seats>]` and `remove <number>`. `meeting place <number.version>` tells
  which are free for a meeting, and with the number of a place or `none` after it books that or gives it back; `meeting
  place-following` does it for the meeting and those after it. `meetings` says where each is.
- `meeting roles <number.version>` shows who may do what in a meeting when it begins (T566). After it, `only presenters` with any
  of `speak`, `show` and `share`, `everybody`, `present PERSON` or `present no more PERSON` changes that, as in a call.
- `meeting notes <number.version>` shows the notes of a meeting (T558). With `add` and a text after it that text becomes their
  last line, and with `from` and a file the file takes their place.
- `meeting guests <start> <minutes> <days> <name> | <title> | <agenda>` schedules a meeting with guests, whose link works that
  many days, and prints its link, or only its code when the server has no entrance for guests. Neither is shown again.
- `meeting invite <link> <weeks> <address>,<address> | <message> | <folder>` writes the email that invites to it (T370r), in
  Downloads or that folder. `<weeks>` says which week the meeting is in, as for `meetings`; it, the addresses, the message
  and the folder may be left out.
- `lobby <meeting>` shows the guests by number. After it, `admit`, `decline` or `remove` and a number decide about one,
  `off anyone` lets new guests enter directly, `on` brings the lobby back, and `close` closes the link.
- `crewcraft lab call` with a meeting's number after the room joins that meeting.

## Open questions for the owner

1. Who may edit or cancel: this design says the owner, room admins and room owners. Should any member who may post?
2. A colleague can join a meeting any time before it is cancelled, days early or long after its end. Should joining open
   only near the start and close some time after the end, as it does for guests (T370s)?
3. System lines are written in UTC, because the server has no time zone database. The app puts the start in the
   person's own zone when it shows the line (T511, `local_clock::meeting_line`). Should lines carry the time as data
   instead?
