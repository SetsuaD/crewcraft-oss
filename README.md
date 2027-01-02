<h1 align="center">CrewCraft</h1>

<p align="center">
  <b>Self-hosted team chat; open source, built from scratch in pure Rust.</b>
</p>

<p align="center">
  Chats, teams with threaded channels, end-to-end encrypted calls and meetings, guests by invite link, shared files,
  documents you edit together, calendar, contacts, user management, plugins and themes, on a server you own.
  Rust from end to end: a Linux server, native egui apps for desktop and mobile, and the same client in the browser
  through WebAssembly.<br>
  <i>An independent app, built to the Craft apps' conventions.</i>
</p>

<p align="center">
  <img alt="Written in Rust" src="https://img.shields.io/badge/written%20in-Rust-2b47b5?style=flat-square&logo=rust&logoColor=white">
  <img alt="Server on Linux; clients on Windows, macOS, Linux, Android, iOS and the web" src="https://img.shields.io/badge/runs%20on-Linux%20server%20%C2%B7%20desktop%20%C2%B7%20mobile%20%C2%B7%20web-3b5bdb?style=flat-square">
  <img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-2b47b5?style=flat-square">
  <img alt="Strict mTLS: the server answers only enrolled devices" src="https://img.shields.io/badge/server-strict%20mTLS%20%C2%B7%20dark-3b5bdb?style=flat-square">
  <img alt="Status: early development" src="https://img.shields.io/badge/status-early%20development-lightgrey?style=flat-square">
</p>

> [!NOTE]
> **Early development: this is a beta.** Installers for the desktop app and the server are under
> [Releases](https://github.com/SetsuaD/crewcraft-oss/releases), and [What works today](#what-works-today) says what
> they do. They are not code-signed yet, so Windows and macOS warn before the first start. Things change between
> versions: make a backup of your server before you update it. The plan is in [ROADMAP.md](ROADMAP.md), and
> [CONTRIBUTING.md](CONTRIBUTING.md) says how to pick up a task.

<p align="center">
  <a href="#why-crewcraft">Why CrewCraft</a> ·
  <a href="#what-works-today">What works today</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#roadmap">Roadmap</a> ·
  <a href="#contributing">Contributing</a> ·
  <a href="#license-and-credits">License and credits</a>
</p>

## Why CrewCraft

- **Dark by design.** The staff entrance completes a TLS handshake only with a device that holds a client certificate
  the server issued. Everything else gets a closed connection and no bytes: no login page, no banner, nothing to probe.
- **Every person, every sign-in.** Devices are enrolled from an emailed one-time code, keys never leave the device, and
  every person signs in with an authenticator-app code. The server never trusts a name a client claims.
- **Yours to run.** One server binary on a Linux machine or VM, with its own certificate authority created at install
  time. No third-party service is in the path, and nothing phones home.
- **Familiar from day one.** The layout workplace chat usually has, with chats, teams and their channels, calls and
  files, worked towards row by row in [docs/PARITY.md](docs/PARITY.md), in CrewCraft's own look.
- **Keeps itself current.** The server updates itself from signed releases and rolls back if the new version fails its
  health check; every app then updates from its own server, never from the internet (REQUIREMENTS 2.21).
- **Your look, kept private.** Theme addons are files you install on your own server. They never leave it, and every
  theme must pass the accessibility contrast checks (REQUIREMENTS 2.19).
- **Rust from end to end.** Server, media server, desktop, web and phone apps, plugins and tooling; the gate refuses
  other languages (docs/SPEC.md section 7).
- **Built in the open.** Clean-room, MIT OR Apache-2.0, and every open task is a written behaviour plus the test that defines it.

## What works today

Everything below runs between the server binary and the desktop app, and is proven by the tests named in each task
under `tasks/`.

**Joining and signing in**
- Enroll a device from an invitation link. The app checks the server against the fingerprint in the link, and the
  device key stays in the system key store.
- An authenticator code at every sign-in, or sign-in through your organization's OpenID Connect provider. Who signs in
  that way is asked for the email address only.
- Resume on the same device for up to 12 hours without a new code.

**Chat**
- Write to one person: the two of you have one direct message, whoever opens it first. Keep notes to yourself, which no other user sees.
- Make a group room: name it, find the people by their address, and it appears in their list within seconds.
- The command-line chat goes from room to room too: `rooms` lists yours, `go <room>` goes to one, and
  `room new <name> | <address>, <address>`, `direct <address>` and `notes` start new ones.
- A room's owners and admins add and remove people and give roles, and anyone can leave. The room says each change in
  a line, and a room you are no longer in leaves your list. In the window the Members button of a room shows who is in
  it, with each person's role, and offers what your own role allows; it asks before it removes someone, makes someone
  an owner or lets you leave. The command-line chat does the same (`members`,
  `member add|remove|member|admin|owner <email>`).
- A room's owners and admins give it another name and a topic, in the Members pane or on the command line (`room`,
  `rename <name>`, `topic [<text>]`). The room list and the room's heading show the name, the topic is under the
  heading, and the room says each change in a line. A direct message, your notes and an archive are named for their
  people.
- They also archive a room and restore it, in the Members pane or on the command line (`archive`, `restore`). Everyone
  still reads and searches an archived room, listed under Archive, and nobody writes in it until it is restored.
- And they say who can write in a room: everyone, only admins with replies by everyone, or only admins. That makes a room
  for announcements. It is in the Members pane, or `posting everyone|replies|admins` on the command line; whoever cannot
  start a post there reads why in place of the message box. A single member can be let post there too, with Change next
  to their name or `member allow <email>` and `member disallow <email>`.
- Teams, each with channels: a team has a General channel from the start, its owners and admins add others, and everyone
  in the team is in all of them. People are added to the team or taken out of it in General, once for every channel. The
  room list has each team with its channels under it, and New team and Add channel make them. On the command line:
  `teams`, `team new <name>`, `team rename <name>` and `channel new <name>`.
- A new team can start with the channels another of your teams has: their names, topics and rules for who can write, and
  none of what is in them. Pick it in the New team form, or write `team copy <name>` in a channel of the other team.
- Whoever leads a team also archives it with every channel, and restores it, in General's Members pane or with
  `team archive` and `team restore`. A channel that was archived on its own before stays archived.
- Private channels, for part of a team: whoever makes one adds people of the team to it, and nobody else is told that it is
  there. Whoever leaves the team is out of it too. On the command line: `channel private <name>`.
- Channels shared by several teams, for work they do together: everyone in any of the teams is in the channel, and people
  come and go with their team. Whoever leads both teams shares it, with Share with in its Members pane or `channel share
  <team>`, and whoever leads one of them stops it, with `channel unshare <team>`.
- A channel shows posts, each with who wrote it, its latest replies under it and a Reply button; all its replies are in
  its thread. Other rooms and direct messages stay a conversation in bubbles.
- A library in every room: folders and documents that keep their earlier versions, and a bin from which what was deleted
  can be restored for 30 days. Your own notes room has your own files. In the app it is the Library button beside Members;
  on the command line `library list`, `library put <file>`, `library get <document>` and more. A file of a message is kept
  in any library you can change, and a document is sent in a message, without saving it on your computer first. The Files
  area searches the libraries of all your rooms as well as the files of messages. A document's "Links" make a link that lets others
  on the server open it, or save new versions of it, until a day you choose. "Open in file
  manager" shows all your libraries in your computer's file manager until you sign out, so any program opens documents there
  and saves into them; on the command line it is `library open`.
- Emoji in color and the letters of every script, drawn with your device's own fonts. The Emoji button by the message box
  finds one by its name.
- GIFs and other moving pictures play in the conversation, with a button that pauses them. Stickers: make one from any picture
  in a message you can read, and everybody on the server finds it by name behind the Stickers button and puts it in a message;
  on the command line `stickers` and `sticker send <name>`.
- Tabs over a room: a web page, a document of its library, or notes that everybody in the room writes together. On the command
  line `tabs`, `tab page <name> | <address>` and `tab notes <name>`.
- Every room you are in, hundreds if need be, with unread counts kept across your devices, and recovery of the
  current state after a gap in history.
- Every message says when it was sent, in your own time zone: the time today, with the date on any other day.
- Messages with **bold**, *italic*, ~~struck~~ and `code` words, lists, quotes and blocks of code, written with the usual
  marks, and links that open in your browser: a link that names one site and leads to another shows where it goes.
  Copy link on a message or a room gives a link that opens it in the app of anyone who is in that room, also from an
  email or a web page on Windows, Linux, Android and iPhone; so does an invitation link. On a computer CrewCraft runs
  once: starting it again shows the window that is open.
  A line that starts with `# ` is a title, and one that starts with `#! ` is the headline of an announcement, on a band
  across the message.
  The Format button writes the marks for you, around the words you select; so do Ctrl+B, Ctrl+I and Ctrl+E.
- Send, edit and delete your own messages (an admin or an owner of a room can delete what others wrote in it, and the
  server's audit log says so); a line says where a message was deleted; what a message said before it was edited, for its
  author and for an admin or an owner; threaded replies, which can be edited, deleted
  and reacted to like any message; quote replies; reactions with any emoji, on the command line `react <cursor> <emoji>`;
  pinned messages and a Saved list.
- Forward a message, with its files, to another room or person. The server makes the copy, so it says who wrote the
  message and when, whoever sent it on. The command-line chat does the same (`forward <cursor> <room>`).
- Mention a person, a group such as `@on-call`, or everyone in the room: type `@` and pick from what is offered, or write
  the name yourself. Whoever runs the server says who is in a group.
- Choose what each room notifies you of: all messages, mentions only, or nothing. The choice follows you to all your
  devices. In the command-line chat: `notify all`, `notify mentions`, `notify nothing`.
- Quiet hours on a computer, every day or as a pause for an hour or until tomorrow: no notifications and no flashing
  taskbar. They are kept in `quiet.toml` in the app's data folder, which can also be written by hand while the app is
  closed.
- Choose light or dark colors, or let them follow the device, and the high-contrast theme. The choice shows at once and is
  kept on that device in `my-colors.toml` in the app's data folder.
- Whoever runs the server gives every app the organization's name, its own themes, also for some groups only, and the colors to
  begin with ([docs/SERVER.md](docs/SERVER.md)). What a person chooses goes before that.
- Make text and buttons larger or smaller, from 80 to 200 %, under Display or with Ctrl+Plus, Ctrl+Minus and Ctrl+0. It is
  kept on that device with the colors. Until you choose, a phone, Windows and Linux say how large (their own setting for text).
- Devices that are set to high contrast get the high contrast theme until you choose one, and where they are
  set to less motion nothing fades or glides. In a small window, or at a large size, the app shows one thing at a time as it does
  on a phone.
- See which version the app is, and the license of all the software in it, under About, before signing in too.
  `crewcraft licenses` lists the same, and `crewcraft licenses <name>` prints the license texts of one.
- Mark a message important or urgent. An urgent one tells people again every two minutes until they read it, for twenty
  minutes at most, and a person can send five an hour. In the command-line chat: `important <message>`, `urgent <message>`.
- Narrow the room list to what is unread, to direct messages or to rooms.
- Put your rooms under headings of your own, in your order, and fold away the ones you do not need now. Your sections are
  the same on all your devices. With a mouse, drag a room into a section or beside another room, and a section by its
  heading; Esc gives up.
- The command-line chat also marks a room read or unread, keeps it at the top of your list, hides it and changes your
  sections (`read`, `unread`, `pin`, `unpin`, `hide`, `unhide`, `sections`, `section ...`).
- See your own devices, sign out one you left signed in, or all others, and remove one that is lost. In the command-line
  chat: `devices`, `device sign-out <number>`, `device sign-out others`, `device remove <number>`.
- Add your phone or another computer yourself: "Your devices" shows a link, also as a picture for a phone's camera, after a
  code of your authenticator. On the command line: `device invite <code>`.
- Work without the mouse: Ctrl+K (Cmd+K on a Mac) opens a box that goes to a room, a person or a command by part of its
  name, such as "mute" or "pause", and F1 lists the keyboard shortcuts.
- Scroll back to a room's first message, and search all messages, or only the active rooms, the archive or one room. A
  hit opens its room on the message, however old it is.
- Files: attach them from the computer's file chooser or by dropping them, paste a screenshot into a message, download them, image previews that open as large as the window, a Files area for every file in your
  rooms, by kind, room and words, and per-person storage quotas. On a computer, open what you saved or show it in its
  folder. In the command-line chat: `send <file> | <message>`, `save <cursor> [<folder>]`; `sync` names the files.
- Voice messages: Record beside the message box records up to 5 minutes, which you can play and take off again before you
  send it. It is an ordinary sound file (Opus in Ogg) that other programs open too, and Play stands beside every such file.
  In the command-line chat: `voice <seconds>`, `voice play <cursor>`.
- A message shows what is behind its first link: the title of the page, what it says of itself, and its site. The server
  looks, so the page never sees who reads the message, and only at the sites its operator lists. In the command-line chat:
  `links <cursor>`.
- Personal room settings shared across your devices: pin a room to the top, mute it, hide it.
- An activity feed of mentions, replies, reactions and missed calls.
- See who is there, busy, away or in a call, and say it of yourself with a line of your own, until a time you choose.
  Do not disturb keeps every device of yours quiet. You are away once you have not used your computer for 5 minutes,
  whatever program you use there; CrewCraft reads how long ago the last input was and nothing else about it.
- Say when you are out of office: from when until when, and what to tell people. Whoever writes to you or mentions you
  reads it above their message box before they send.
- Say which days and hours you work. Others see them in Members, with the time where you are when that is another than
  theirs, and are told above their message box when they write to you outside them. It moves with you to another time zone.
- Find the people of your server by name, job title, department or location. Their card says how to reach them, who they
  report to and who reports to them, and you write to or call them from it. You decide whether yours has a phone number.
- Give yourself a picture. It stands beside your messages, in the members of a room and on your card.
- See who is writing a message in the room you have open.
- What arrives in the room you are reading is read at once, on all your devices.
- See who has read your messages, in direct messages and in rooms of up to 20 people. Who turns this off shows nothing
  and sees nothing.
- Report a message to the people who moderate the server. They see what it said, and can delete it or close the report.
- Administrators look after the people of the server in the app: they list them, add and invite somebody, remove a lost device
  let somebody start over who lost their password or authenticator, and take out somebody who left, whose rooms get another
  owner. All of it is in the audit log. In the command-line chat:
  `server-people [<part of an address>]`, `server-person <address>`, `server-person add|invite|start-over <address>`,
  `server-person remove-device <address> <number>`, `server-person left-dry-run|left <address> [<colleague>]`.
  They look after rooms they are not in, too: who is there, who owns it, and taking somebody out. They read nothing that is
  written there. `server-rooms [<part of a name or an address>]`, `server-room <short name>`,
  `server-room <short name> member|admin|owner|remove <address>`.
  And they set how the app looks for everybody: the organization's name and logo, the theme and the colors to begin with, and themes of
  its own, which they see in their own window before the server gets them (`server-look`).
  And they say what people may do, for everybody, for some groups or for all but some: change or delete what they sent, make
  rooms, send files or urgent messages, start calls, invite guests; and see what one person may do and why (`server-rules`).
  And they make the groups of people that messages mention, rules are for and themes are for (`server-groups`).
- Say what does not work or what would be better with the Feedback button: it goes to the service whoever runs the server
  has named, with a picture of the window only if you want that, and you get the number it was given there.
- Whoever runs the server sees how much it is used, day by day (`crewcraft-server usage`): people, messages, files and
  calls, as counts only. `crewcraft-server call-quality` does the same for the sound of calls: how often there was none and
  why, and how often it was cut off or poor.
- Moderators can list all rooms and read any conversation, except a person's own notes. The server writes each list and each
  page they read to its audit log before they see it, and the app tells everybody that moderators can do this.
- Send a message later: the server sends it at the time you choose, also when your app is closed. Until then you can
  change it, send it now or delete it. It can be sent again every day, weekday, week, 2 weeks or month until a day you
  choose, always at the same time on your clock.
- Polls: ask the people in a room something and let them choose, one answer or several. Everybody sees the count as it
  grows, and who chose what if the poll says so.
- A system notification for a new message in a room you are not looking at, on Linux and Windows; choosing it opens
  that room in the app that is already running. The Windows part is built but has not been tried on a Windows desktop
  yet, and a Wayland desktop that does not say which window has the keyboard may notify for the room you are reading.
  Not on macOS yet.
- Whoever moderates the server gets a system notification when a message is reported, on Linux and Windows. It does not say
  what was reported; choosing it opens the reports.
- When a guest waits to be let into a meeting, the staff of its room get a system notification, on Linux and Windows;
  choosing it opens the lobby.
- A call rings for 30 seconds: a bar says who calls and in which room, with Join and Not now, a system notification says
  it too, and a computer plays a tone on the speaker you chose for calls. A room set to notify you of nothing, and quiet
  hours, keep it silent. "Play a tone when someone calls" is with the choice of speaker, and `crewcraft sound tone
  on|off` does the same. On a phone the bar shows while the app is open; there is no tone there yet.
- How many messages wait is on the app's icon in the tray, on the taskbar entry or in the Dock, and in the window's
  title. Muted and hidden rooms are not counted.
- Mute sounds in the tray icon's menu silences the tone for calls and the sound of notifications on this computer; you
  still hear the call you are in. It is also with the choice of speaker, and `crewcraft sound all on|off` does the same.
  The menu also names the version you have, or the newer one to update to.
- The taskbar entry flashes (on macOS the dock icon bounces) for a new message or a ringing call while you are in
  another program, until you come back to the app.

**Calls and meetings**
- Start and join a call in a room, with ringing, missed calls and history lines, and a page of past calls to call back
  from. Media is end-to-end encrypted
  (SFrame, RFC 9605) and goes through CrewCraft's own media server. On a computer you hear each other through the
  microphone and speaker you choose, without a headset too: echo and steady noise are taken out. You can mute yourself
  from anywhere in the window, and turn on your camera: everybody's picture shows above whatever you are doing. A computer
  uses the camera you choose, and a phone its front or back one. On a computer a screen or a single window can be shared with the call.
- Pop out the call into its own window, which can stay on top of other apps, and go on writing in the first one.
- Open a chat in its own window, which can stay on top of other apps, and work in another room beside it. Up to eight chats
  can have one.
- When the connection is poor, the call says what that does: the others do not hear all you say, you do not hear all they
  say, or it arrives late.
- In a call, raise a hand, react, and see who did. Whoever started the call or called the meeting, and the room's admins
  and owners, can mute everybody else, take hands down and put one person in the spotlight. People unmute themselves.
- Put a call on hold, join another one meanwhile, and go back to either. The others see who has it on hold.
- Move a call you are in on another device to this one.
- Ring somebody else into the call. Somebody who is not in its room joins in a new room, where the call goes on with everybody
  who was in it. A call can be handed over: you leave it once the other person is in it.
- Split a call into small groups, for some minutes or until you bring everybody back. Each group hears and sees only itself, and
  whoever leads the call can visit them and move people.
- A calendar showing a week of meetings, in your own time zone: schedule, edit, cancel and join, with conflict
  handling and changes made by others shown as they happen. A meeting can be saved as a calendar file (iCalendar) for
  another calendar of yours. During and after a meeting you see who came, when and for how long, guests too, and can save
  that as a file for a spreadsheet. A meeting has notes that everybody in its room writes together, before, during and
  after it, and before it begins you choose who may speak, show a camera and share a screen in it. Meetings can repeat: every day, week or month, for example, and go on differently from any of them on. Everybody in the room can say whether they come, sees who does, and can propose another time. An administrator lists the places to meet, such as meeting rooms, and whoever plans a meeting books one that is free then. The form offers times at which everybody is free. The command-line chat does all of it too, the lobby included.
- Guest meetings on the server: an expiring guest link, a lobby, admit, decline and remove. Guests cannot join from a
  browser yet.

**History and administration**
- Import history from a Microsoft Teams export as read-only archive rooms, and carry an archived conversation on as an
  active one.
- Invite people, create rooms and add members while the server runs, from an owner-only control socket.
- Export everything one person wrote, or a whole room, for a legal request: pages to read, the same for programs, the files,
  and checksums that show later that nothing was left out or changed.
- Remove messages for good after as many days as you say, for the whole server or a room, and hold what a legal case needs.
- Take the words of removed and deleted messages, and their files, off the server's disk while it runs.
- Release signatures and signed release manifests for updates.
- Themes: the window takes its look from a contrast-checked theme file.
- Screen readers: named controls and previews, and announcements of new messages elsewhere, calls and connection
  changes ([docs/ACCESSIBILITY.md](docs/ACCESSIBILITY.md) lists the known gaps).

**Phones:** Android and iOS builds open the app with a phone layout. They are early and not yet in any store.

**Installers** for Windows, macOS and Linux are under [Releases](https://github.com/SetsuaD/crewcraft-oss/releases), with
`SHA256SUMS.txt` to check a download against. To build from source instead:

## Quick start

Rust 1.95 or newer.

```sh
git clone https://github.com/SetsuaD/crewcraft-oss.git
cd crewcraft-oss
bash ci/validate.sh                  # the whole gate: format, lint, every test, sanitize scan
cargo build --release --workspace
```

On Windows, `setup.bat`, `run_dev.bat` and `build.bat` do the same. The two programs are then
`target/release/crewcraft-server` (the server) and `target/release/crewcraft` (the desktop app); the commands below
assume they are on your `PATH`.

## Run a server

The server answers only enrolled devices. One data directory holds everything: its certificate authority, accounts,
rooms, the settings `first-run` records (`server.conf`) and the public root certificate (`trust-root.der`).

```sh
# Once, in a private terminal: the administrator's invitation is shown here and nowhere else.
crewcraft-server first-run /srv/crewcraft --name chat.example.org --admin admin@example.org --listen 0.0.0.0:7443
crewcraft-server serve /srv/crewcraft                       # until interrupted
# In another terminal, while it serves:
crewcraft-server invite /srv/crewcraft person@example.org   # private terminal again
crewcraft-server room /srv/crewcraft admin@example.org General      # prints "Room <room>"
crewcraft-server add-member /srv/crewcraft <room> admin@example.org person@example.org
```

`invite`, `room` and `add-member` reach a running server over its control socket on Linux and macOS; on Windows, stop
the server first. Stopping it (Ctrl+C, or SIGTERM from a service manager) keeps everything: start `serve` again and
signed-in apps reconnect on their own. To try it on one machine, use `--name localhost` and leave out `--listen`.

`--name` is the DNS name or IP address clients connect to; the server certificate is signed for it. `--listen`
defaults to `127.0.0.1:7443`. Behind port forwarding, `--public-port <port>` is the port people connect to, and
invitations carry it. For a scripted install (no terminal), add `--invitation-file <new-file>` to `first-run` or
`invite`: the invitation goes to that new file, readable by its owner only; delete it once the person has enrolled. Each invitation is shown as a
`crewcraft://enroll?server=<name:port>&code=<code>&root_sha256=<hex>` link and as its parts. Send the person the
link over a channel you trust: it is their invitation. `crewcraft-server --help` lists every command, including the
loopback-only `lab` ones.

[docs/SERVER.md](docs/SERVER.md) covers running the server as a service (systemd), scripted installs, backups and checking that it
is dark.

## Use the desktop app

Run `crewcraft` (no arguments) to open the window.

1. **Join:** paste the invitation link and choose a password. The app fetches the server's root certificate and
   accepts it only if it matches the fingerprint in the link, so a link copied from a trusted message is all it needs.
2. **Authenticator:** add the entry the app shows to any authenticator app, then type its current code.
3. **Sign in** with your email, password and a fresh code. The code from step 2 is used up, so wait for the next one.
   Every sign-in asks for a code.

The enrolled device is kept in your user data folder (`%APPDATA%\CrewCraft` on Windows,
`~/Library/Application Support/CrewCraft` on macOS, `$XDG_DATA_HOME/crewcraft` or `~/.local/share/crewcraft` on
Linux), so the next start goes straight to sign-in, or, within 12 hours of your last sign-in, straight back to your
rooms without a code. The file is sealed with a key kept in your system's key store
(Credential Manager on Windows, the login Keychain on macOS, the Secret Service on Linux, such as GNOME Keyring or
KWallet), and on Unix the folder and file are also owner-only. On a Linux desktop without a Secret Service the app says
so and does not save the enrollment, unless you create an empty file named `plain-device-record` in that folder to
keep it in a plain, owner-only file instead (docs/SECURITY-DESIGN.md section 2).

**Start with your computer:** the tray icon's menu has *Start when I sign in to this computer*. It is off until you
turn it on. `crewcraft start-with-system on` does the same from a terminal (`off` turns it off, and without a word it
says which it is), for a desktop that shows no tray icon. It is your own account's setting and needs no administrator:
the `CrewCraft` value in your `Run` key on Windows, `crewcraft.desktop` in `$XDG_CONFIG_HOME/autostart` or
`~/.config/autostart` on Linux, and a launch agent in `~/Library/LaunchAgents` on macOS. It has been tested on Linux.
The Windows and macOS entries are built but have not been tried on those systems yet. The app opens its window when
it starts this way, because every sign-in asks for a code.

## Architecture

| Path | Owns |
|---|---|
| `crates/totp` | RFC 6238 one-time passwords, base32, `otpauth://` URIs |
| `crates/enroll` | enrollment codes and the bootstrap key they derive |
| `crates/accounts` | standalone accounts: email identity, password hashing, PKCE for mail-client sign-in |
| `crates/proto` | wire types shared by server and clients |
| `crates/server-core` | server behaviour: accounts, devices, rooms, messages, access rules |
| `crates/client-core` | client behaviour shared by desktop, web, Android, iOS |
| `apps/crewcraft-server` | the server binary (dark TLS, web client, admin console) |
| `apps/crewcraft` | the desktop client |
| `tasks/` | open work, one test per task |
| `xtask` | build tasks: `cargo xtask dist` writes the release packages ([docs/RELEASE.md](docs/RELEASE.md)) |
| `ci/validate.sh` | the whole gate |

| Read | For |
|---|---|
| [docs/SPEC.md](docs/SPEC.md) | what CrewCraft is: deliverables, onboarding, scope |
| [docs/SECURITY-DESIGN.md](docs/SECURITY-DESIGN.md) | keys, dark enrollment, TOTP, sessions |
| [docs/REQUIREMENTS.md](docs/REQUIREMENTS.md) | the behaviours CrewCraft must have, section by section |
| [docs/CLEAN-ROOM.md](docs/CLEAN-ROOM.md) | rules that keep this an independent, publishable codebase |
| [docs/PARITY.md](docs/PARITY.md) | the feature parity list, row by row |
| [docs/NON-RUST-DEPENDENCIES.md](docs/NON-RUST-DEPENDENCIES.md) | the only dependencies allowed to contain non-Rust code |
| [tasks/README.md](tasks/README.md) | work units, each defined by a test |

## Roadmap

[ROADMAP.md](ROADMAP.md) lists the milestones, each ending in something a person can run and proven by a command:
M1 the server core, M2 the dark TLS server, M3 the desktop client, then the web client with user management,
installers, mobile apps, calls and guests, files, calendar and contacts, collaborative documents, plugins and themes,
a parity sweep and 1.0.

## Downloads

None yet. The first public beta, version `2026.12.N` (due 2026-12-31, [ROADMAP.md](ROADMAP.md)), will be published on
this repository's Releases page: the desktop app for Windows (MSI), Linux (AppImage and deb) and macOS (DMG), and the
server for each, with a `SHA256SUMS.txt`. Every release is versioned by the date of its commit, `YEAR.MONTH.DAY` (such
as `2026.12.2`), so the version shows how current an installed app is; `crewcraft --version` and
`crewcraft-server --version` print it. The packages are built with `cargo xtask dist`; how, and what each one holds, is in
[docs/RELEASE.md](docs/RELEASE.md). The beta builds are not code-signed: Windows warns before running them, and macOS
needs the app opened from the context menu the first time. `docs/ACCEPTANCE.md` lists what each release must pass first.

## Secrets & access

None. The server will generate its own certificate authority at install time, under its data directory; nothing secret
is committed to this repository, and the sanitize scan in the gate fails on private keys.

## Vendored binaries

None in the repository. The Linux AppImage release asset starts with the prebuilt AppImage runtime, which is not
committed: the person building a release passes it in, pinned by SHA-256 (version, source and license in
[docs/NON-RUST-DEPENDENCIES.md](docs/NON-RUST-DEPENDENCIES.md)).

## Contributing

Contributions of code, tests, documentation and bug reports are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) and
[AGENTS.md](AGENTS.md) (the shared Craft rules, and how they apply here), then pick an open task in
[`tasks/`](tasks/README.md). Report security problems privately as described in [SECURITY.md](SECURITY.md).

## License and credits

CrewCraft is licensed under either of the [Apache License 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT), at
your option. Copyright (c) 2026 CRU Technologies and the CrewCraft contributors. Required notices are in [NOTICE](NOTICE); assets, when there are
any, are listed with their authors and licenses in [ATTRIBUTION.md](ATTRIBUTION.md). Contributors are credited in
[`contributors/people.toml`](contributors/people.toml).

CrewCraft is an independent community project. It follows the conventions of the open-source Craft apps by the
ArtCraft team and uses [egui](https://github.com/emilk/egui) for its interface, but it is not made, endorsed or
reviewed by the ArtCraft team, and it carries none of their trademarks.
