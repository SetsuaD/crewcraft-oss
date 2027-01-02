# Running a CrewCraft server

The server is one program, `crewcraft-server`, and one data folder that holds everything: its certificate authority,
accounts, rooms, journals, uploaded files, the settings `first-run` records and the public root certificate. Back it up
(section 6) and keep it readable by the server's account only.

Only devices the server has enrolled get past the TLS handshake. Anything else, including a browser or a scanner, gets a
closed connection and no data.

## 1. Install

Download `crewcraft-server-<version>-<os>-<arch>` from the release page, check it against `SHA256SUMS.txt`, and unpack
it. On Linux, put the program somewhere on the system path:

```sh
sha256sum -c --ignore-missing SHA256SUMS.txt
tar -xzf crewcraft-server-2026.12.2-linux-x86_64.tar.gz      # the version is the release date, YEAR.MONTH.DAY
sudo install -m 0755 crewcraft-server-2026.12.2-linux-x86_64/crewcraft-server /usr/local/bin/
```

## 2. First run

Pick the name people's devices will use to reach the server (a DNS name, or an IP address) and the address to listen
on. In an interactive terminal:

```sh
crewcraft-server first-run /var/lib/crewcraft --name chat.example.org --admin admin@example.org --listen 0.0.0.0:7443
```

It prints the administrator's invitation as a `crewcraft://enroll?...` link. The link holds a one-time secret: send it
to the administrator privately. Opening it in the desktop app enrolls their device.

For a scripted install (no terminal), write the invitation to a new file instead; the file is created readable by its
owner only, and an existing file is never overwritten:

```sh
crewcraft-server first-run /var/lib/crewcraft --name chat.example.org --admin admin@example.org \
  --listen 0.0.0.0:7443 --invitation-file /root/admin-invitation.txt
```

Delete the file once the person has enrolled. Behind port forwarding (listening on 7443, reached on 443, say), add
`--public-port 443` so invitations carry the port people actually connect to.

`first-run` never changes an existing folder.

## 3. Run it as a service (systemd)

Create a system account and give it the data folder:

```sh
sudo useradd --system --home /var/lib/crewcraft --shell /usr/sbin/nologin crewcraft
sudo install -d -o crewcraft -g crewcraft -m 0700 /var/lib/crewcraft-setup
sudo -u crewcraft crewcraft-server first-run /var/lib/crewcraft --name chat.example.org --admin admin@example.org \
  --listen 0.0.0.0:7443 --invitation-file /var/lib/crewcraft-setup/admin-invitation.txt
```

Send the invitation in `/var/lib/crewcraft-setup/admin-invitation.txt` to the administrator privately, then delete it.

`/etc/systemd/system/crewcraft-server.service`:

```ini
[Unit]
Description=CrewCraft server
After=network-online.target
Wants=network-online.target

[Service]
User=crewcraft
Group=crewcraft
ExecStart=/usr/local/bin/crewcraft-server serve /var/lib/crewcraft
Restart=on-failure
# The server stops cleanly on SIGTERM: it stops accepting, lets open requests finish and closes its journals.
KillSignal=SIGTERM
TimeoutStopSec=20
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
ReadWritePaths=/var/lib/crewcraft
UMask=0077

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now crewcraft-server
journalctl -u crewcraft-server -f      # "CrewCraft listening on 0.0.0.0:7443 as chat.example.org:7443"
```

A port below 1024 needs `AmbientCapabilities=CAP_NET_BIND_SERVICE`; forwarding a high port is usually simpler.

## 4. People and rooms

Run these as the server's account. `invite` prints a new invitation (or writes it with `--invitation-file`):

```sh
sudo -u crewcraft crewcraft-server invite /var/lib/crewcraft person@example.org --invitation-file /var/lib/crewcraft-setup/person.txt
sudo -u crewcraft crewcraft-server room /var/lib/crewcraft admin@example.org General         # prints the room's name
sudo -u crewcraft crewcraft-server add-member /var/lib/crewcraft <room> admin@example.org person@example.org
```

For another device of someone who has an account (a phone, a new computer), they make the link themselves on a device they are
signed in on, under "Your devices"; it lasts an hour and is `device.invite` in the audit log. When they have no device at
hand, run `invite` again with the same address. They enroll with the password and the authenticator they already have, or
through your organization's sign-in as before. Their earlier devices go on working, but each asks for a sign-in once more.
A person can have ten devices.

Someone who starts next week can be added now, before they sign in for the first time:

```sh
sudo -u crewcraft crewcraft-server person-add /var/lib/crewcraft person@example.org
```

From then on others find them, write to them and put them in rooms, and the app shows them as "Not signed in yet". They still
need an invitation, before or after that, and find everything when they come. `person-reset` takes an address back that was
added by mistake; its rooms keep it as a member until somebody takes it out. A server from before this command cannot open
data in which someone was added.

On a server with your organization's sign-in ([how to set it up](SECURITY-DESIGN.md#9-signing-in-through-an-external-openid-connect-provider-plan-task-t611)), one link can do for everybody:

```sh
sudo -u crewcraft crewcraft-server joining-link /var/lib/crewcraft make example.org --days 30
sudo -u crewcraft crewcraft-server joining-link /var/lib/crewcraft show
sudo -u crewcraft crewcraft-server joining-link /var/lib/crewcraft end
```

Put the link where only your people see it. Whoever opens it with the app and signs in at your organization gets an account, if
your provider vouches for their address (the claim `email_verified`) and the address is at a domain you named; `example.org`
does not include `mail.example.org`. They need no invitation, and are in no room until somebody adds them. Whoever has the
link can reach the server's sign-in, but gets nothing without your organization's. There is one link at a time: a new one ends
the one before. It works for 30 days, or up to 365. The audit log says `person.join` for each person. Before you make one:

- Your provider decides who gets in, so its addresses must be right: people must not be able to give themselves another
  address there. Where not everybody with an address should use the chat, let an [authorizer](AUTHORIZER.md) decide too.
- Somebody whom `person-left` or `person-reset` took out can come back with the link while your provider still signs them in.
  Take away their sign-in there first, or end the link.
- It is for a first device. The next ones come from "Your devices" in the app, or an invitation.
- A server from before this command cannot open data in which a link was made.

These commands work while the server runs; there is no need to stop it. A running server listens on a control socket in its data
folder (`control.sock`), which only the server's own account can use, and the commands hand it their request: the
person can enroll at once, and a new member sees the room the next time their app lists rooms. With the server stopped,
the commands open the data folder themselves, as before. Run them as any other account and they are refused.

### A lost device or authenticator, and someone who leaves

```sh
sudo -u crewcraft crewcraft-server person-devices /var/lib/crewcraft person@example.org       # number, live or revoked, name
sudo -u crewcraft crewcraft-server person-revoke /var/lib/crewcraft person@example.org 3
sudo -u crewcraft crewcraft-server person-reset /var/lib/crewcraft person@example.org
sudo -u crewcraft crewcraft-server person-left /var/lib/crewcraft person@example.org --to colleague@example.org --dry-run
```

- **A lost phone or computer:** the person can remove it themselves on another of their devices, under "Your devices". When
  they have no other, `person-devices` shows the numbers and `person-revoke` stops that device. The person's other
  devices go on working.
- **A lost authenticator, or a forgotten password:** `person-reset`, then `invite` again. With the new invitation the person
  chooses a new password and sets up a new authenticator, as they did the first time.
- **Someone who leaves:** `person-left`, and no new invitation. It does what `person-reset` does, and takes them out of every
  room. A room they own alone gets another owner: the colleague after `--to` when they are in it, otherwise an admin of the
  room, otherwise a member, the first by address. Each room says who left and who owns it now. Direct messages, archives and
  what they wrote stay. It names the rooms that are still theirs because nobody else there can become the owner: put
  somebody in with `add-member`, let them sign in, and run it again. With `--dry-run` it only says all this.
- **An invitation that went to a wrong address:** `person-reset` with that address withdraws it.

`person-reset` stops every device of the person, ends their sign-ins, withdraws their unused invitation and forgets their
password and authenticator, or which account at your organization's sign-in they are. Whoever has it open is out at once.
What they wrote stays, and so does their place in their rooms: they find both again when they come back. For the same
reason, do not invite somebody else at an address that belonged to another person: they would find that person's rooms and
direct messages. Check that the request really comes from the person before you reset and invite: whoever gets the new
invitation is that person from then on. Both changes are in the audit log (`crewcraft-server audit`). A server from before
these commands cannot open data in which someone was reset.

### Who and what there is

```sh
sudo -u crewcraft crewcraft-server people /var/lib/crewcraft                    # address, state, devices that work, roles
sudo -u crewcraft crewcraft-server rooms /var/lib/crewcraft                     # short name, kind, people, an owner, name
sudo -u crewcraft crewcraft-server rooms /var/lib/crewcraft person@example.org  # the rooms of one person
sudo -u crewcraft crewcraft-server room-members /var/lib/crewcraft <room>       # address and role
sudo -u crewcraft crewcraft-server remove-member /var/lib/crewcraft <room> admin@example.org person@example.org
```

One line each, with tabs in between, so a spreadsheet opens them. A room's kind is `room`, `archived` (its people archived
it and can restore it), `archive` (it was imported) or, with `--direct`, `direct`. `active` means that the person has a device that works; what
your organization's sign-in or authorizer says about them is not in it. `rooms` leaves out direct messages and archived
one-to-one conversations unless you add `--direct`, and never lists somebody's own notes. `remove-member` works as an owner
taking somebody out in the app: the room says so, and a call they are in ends for them.

A channel of a team has the people of its team. `add-member` and `remove-member` refuse a person there and name the
team's General room, where one change counts for every channel. A channel that is shared with other teams has their people
too, and a change in the General room of any of them counts there. A private channel has people of its own, who are changed
there: `add-member` puts in it whoever is in the team already.

### How much it is used

```sh
sudo -u crewcraft crewcraft-server usage /var/lib/crewcraft      # the last 30 days
sudo -u crewcraft crewcraft-server usage /var/lib/crewcraft 90   # up to 366
```

A line for each day and one, `all`, for them together, with tabs in between: people who wrote or were in a call, messages,
messages of service accounts, files, calls, calls nobody else joined, and the minutes all calls took. `people` in the
last line counts each person once. These are only counts: the command names nobody and no room. Days are in UTC, and a call
counts for the day it started. Deleted messages, imported history and people's own notes are left out. Nothing is recorded
for this, so it also covers the time before you installed this version.

### Why calls have no sound

```sh
sudo -u crewcraft crewcraft-server call-quality /var/lib/crewcraft      # the last 30 days
sudo -u crewcraft crewcraft-server call-quality /var/lib/crewcraft 90   # up to 366
```

When somebody leaves a call, their app tells the server how its sound was. This counts what the apps said, a line for each
day and one, `all`, for them together, with tabs in between:

| Column | How many times | Where to look |
|---|---|---|
| `in calls` | somebody was in a call | |
| `no media server` | there was no sound because the media server did not answer this server | `health`; the media server and its link |
| `no way through` | the media server answered, but nothing came through between it and the app | the firewall: its UDP port must be open from where people are, and `address` in `media.toml` and the media server's `public-address` must be the one they reach. For networks that let no UDP out, `tcp-listen` ([CALLS.md](CALLS.md), Networks without UDP) |
| `cut off` | the connection was lost during the call, once or more often | the person's network, or a restart of the media server |
| `poor` | in a tenth of the call or more, words went missing (one in 20) or came late (0.4 seconds there and back) | the person's network, or the media server's |
| `no microphone`, `no speaker` | there was none that the app could use, during the whole call | the computer's sound settings, and whether the app may use the microphone |
| `seconds to connect` | on average until there was sound; `-` without anybody who had any | |

Days are in UTC, and a call counts for the day it started. Somebody who was in a call twice counts twice, and one line can
count somebody in several columns. Whoever left within 5 seconds without sound counts only as having been in a call. The
command names nobody and no call. Older apps say nothing, nor do guests in a browser or a call on a server without a
media server. An app that closes by itself or loses its power has no chance to say anything, and one that leaves without a
connection says it when it has one again.

### How long messages are kept, and a legal hold

Messages are kept forever unless you say for how many days:

```sh
sudo -u crewcraft crewcraft-server retention /var/lib/crewcraft 365                        # the whole server
sudo -u crewcraft crewcraft-server retention /var/lib/crewcraft forever --room site-north  # one room, also a direct message
sudo -u crewcraft crewcraft-server retention /var/lib/crewcraft server --room site-north   # the room follows the server again
sudo -u crewcraft crewcraft-server retention /var/lib/crewcraft                            # what holds now
```

A room's own period goes before the server's, whether it is longer or shorter. The last command also says how many messages
are older than they are kept. They go **for good**, but not within a day of your last change, so look at that number and put a
slip right in time. A running server looks every hour.

An administrator does the same in the app: "How long messages are kept" in "Rooms of this server", for the whole server or on
a room's page, or `server-keep [<days>|forever [now]]` and `server-room <short name> keep [<days>|forever|server [now]]` on the
command line. When messages would go, the app first says how many, and the commands change nothing without `now`. That number
is of all messages that are too old, also those that stay. Nothing there says that something is held for a case; that is seen
and set only here, and so is the period of a single direct message.

People read it in the app under Options in a room, and with the command `room`: "Messages here are deleted after 90 days,
unless they are pinned or have to be kept." It says nothing where messages are kept forever. An app hears of a change with its
next list of rooms, at the latest when it connects again, and apps from before this say nothing: tell people when you change it.

What goes: the message with its earlier versions, its reactions and its poll, what search and people's activity have of it,
and its files, unless another message or a document has the same file. Imported messages go by when they were written, and
importing the same history again does not bring them back.

What stays, however old: a pinned message; a reported one until a moderator has seen to it; one whose time the server does not
know; people's own notes; documents in libraries; stickers; the tabs of rooms and their notes; meetings and the list of calls; and what a legal case needs:

```sh
sudo -u crewcraft crewcraft-server hold /var/lib/crewcraft case-2026-7 --person person@example.org
sudo -u crewcraft crewcraft-server hold /var/lib/crewcraft case-2026-7 --room site-north
sudo -u crewcraft crewcraft-server hold-end /var/lib/crewcraft case-2026-7
```

A hold on a person keeps what they wrote anywhere, and all of their direct messages, whoever wrote them; `--everything` stops
all removing. The bin of a library is not emptied while its room is held, or somebody who is held saved a document in that
library. Several cases can hold the same; it goes only when no case holds it any more, and a day after `hold-end`.

What a hold does not do: it does not stop people from deleting or changing their own messages in the app. The words then stay
in `rooms.journal`, also when you erase (below), but no command shows them, and the export does not have them. When a case
begins, make an export and a backup too.

Every change is in the audit log (`retention.set`, `hold.begin`, `hold.end`), and so is how many messages go
(`retention.remove`, by `server`), before they do. When it cannot be written, nothing goes.

### Take deleted words off the disk

Nobody is shown a removed or deleted message any more, but its words are still in `rooms.journal` on the server's disk, and a
deleted message's files in `files/`. This takes them off:

```sh
sudo -u crewcraft crewcraft-server erase-removed /var/lib/crewcraft
```

Run it every day or every week (cron or a systemd timer) when messages have to be gone after some time, and look at the exit
status: zero only when all is well. The server can go on running and people notice nothing. The command writes the whole
journal again next to the old one, reads it as a server would, and compares what both say. Only when that is the same does the
server go on in the new one. So it needs twice as much free disk space as `rooms.journal` has, and for that time twice the memory
of the server beside it: with half a million messages one minute and 3.6 GB on our test machine. When anything is wrong it changes nothing, says why, and can be run again.

What goes, of every message that is removed or deleted: its text and what it said before each edit; its poll; the text and
the reason of a report on it, once that is closed; the names of its files, and the files themselves, unless something else has
the same. The text of messages that waited to be sent, or were suggested, and never were, goes too.

What stays:

- **What a legal case holds**, and what a report says that a moderator has not seen to yet.
- **Who wrote it, when, in which room, how long its files were, and whom it mentioned** (`@person@example.org`). Everything
  keeps its number, so that nothing else changes.
- What a message that is there said before an edit: people can look at that.
- **Backups and exports made before.** Remove those yourself, or keep them only as long as the words may be kept.
- Other things than messages: rooms' names and topics, meetings, calls, libraries' lists of documents, stickers, the
  tabs of rooms and their notes, what people say of themselves.
- Perhaps traces on the disk itself: deleting a file does not overwrite it. Encrypt the server's disk.

A service that posted a message which was erased, and asks after a restart of the server to post the same again under the same
key, is told that the key is taken (code 13). Nothing is posted twice.

The audit log has `erase.begin`, and `erase.journal` with the SHA-256 of the journal as it was read and as it was written, before
the server goes on in it. When that cannot be written, the words stay.

### Export what somebody wrote, or a room

For a legal request, or for somebody who asks for what they wrote:

```sh
sudo -u crewcraft crewcraft-server export /var/lib/crewcraft /srv/exports/2026-12-30-person --person person@example.org
sudo -u crewcraft crewcraft-server export /var/lib/crewcraft /srv/exports/2026-12-30-room --room site-north --from 2026-01-01 --to 2026-03-31
```

The first writes every message the person wrote, in every room, direct message and archive, with the versions of documents
they saved, and the meetings and calls they had to do with; the second writes what is in one room, whoever wrote it. `rooms --direct` lists the short names of rooms. The days
are in UTC, and the last one is included; something whose time the server does not know is always in it. The person need not
have an account any more. The server can go on running and people notice nothing. The command reads all messages of the
server while it works, so it takes about as much memory as the server.

The new folder has:

- `index.html`, to open in a browser, with a page for each room in `rooms/`; the uploaded files in `files/`.
- `messages.jsonl` and `documents.jsonl`, the same for programs: one JSON object a line. A message has what it said, what it
  said before each edit, when it was sent, what it answers or quotes, and its files.
- `meetings.jsonl` and `calls.jsonl`. A meeting has its title, start and length, who called it, its agenda and notes, who
  answered what, the guests who were let in, and its calls. A call has who was in it, from when until when. Both count to the
  day they started, or are to start.
- `manifest.json`: what was asked for, how much of it there is in each room, its tabs with the notes in them as they are now,
  and what is not in it. The page of a room has the tabs too. An export about a person has those they added or saved last.
- `SHA256SUMS`, the SHA-256 of every file here (`sha256sum -c SHA256SUMS`).

What shows later that nothing was left out or changed: the command prints the SHA-256 of `SHA256SUMS`, and the audit log has it
too (`export.made`). The manifest names how many bytes of `rooms.journal` were read, and their SHA-256. That file is only ever
added to, so whoever has the server or a later backup can take the same bytes, check them, export again and compare. Only
`erase-removed` writes it again, which the audit log shows (`erase.journal`): keep a backup from before that as long as you may
have to show it. Each page names the numbers of the messages that were deleted in the room.

Not in it: what deleted messages said, and whose they were; anybody's own notes, which nobody else may know of; reactions and
answers to polls; what was said and shown in calls, which the server never has; what a meeting or its notes said before they
were changed; messages that wait to be sent. In the export of a person there is nothing of the others in a meeting or call:
only the title, the time and the person's own answer and stay, the agenda when they called it, and the notes when they
saved them last. Notes are written together, and whose which words are is not kept. `index.html` says so too.

`export.begin` is in the audit log before anything is read; when it cannot be written, there is no export. The new folder
appears under its name only when it is whole, and an existing one is never changed. When an uploaded file is damaged or
missing on the server, the export is made without it, names it, and the command fails. Whoever has the folder can read all
of it: only the server's account can at first, so take care where you copy it, and remove it when it is no longer needed.

### Groups of people, their cards and pictures

A message can mention a group of people by one name, such as `@on-call`. You say who is in it:

```sh
sudo -u crewcraft crewcraft-server group-add /var/lib/crewcraft on-call person@example.org
sudo -u crewcraft crewcraft-server group-remove /var/lib/crewcraft on-call person@example.org
sudo -u crewcraft crewcraft-server groups /var/lib/crewcraft            # each group and how many people it has
sudo -u crewcraft crewcraft-server groups /var/lib/crewcraft on-call    # who is in one
```

Whoever writes in a room can mention every group, and it tells those of its people who are in that room; it puts nobody
in one. The app offers the groups that have people in the room, with how many. A name is up to 32 characters of `a-z`,
`0-9`, `-` and `_`, starting with a letter. It cannot be `everyone`, or what already mentions somebody: with
`ana@example.org` here, no group is `ana`. `person-left` takes the person out of every group. A server from before this
command cannot open data in which there was ever a group.

An [administrator](#administrators) does the same in the app under "Groups of people" (Ctrl+K, "Change the groups of people on
this server"; on a phone under Account), or in the command-line chat with `server-groups`, `server-groups of <group>` and
`server-groups add|remove <group> <address>`. A group is made with its first person and gone with its last. The audit log has
`group.add <group> <person>` and `group.remove <group> <person>` with their name or as the operator's. What people may do
and themes can be for a group; an administrator can put anybody in one, themselves too.

People find each other under "People" in the app, and read each other's card. You can say who somebody is:

```sh
sudo -u crewcraft crewcraft-server person-detail /var/lib/crewcraft person@example.org name "Ana Ray"
sudo -u crewcraft crewcraft-server person-detail /var/lib/crewcraft person@example.org title "Dispatcher"
sudo -u crewcraft crewcraft-server person-detail /var/lib/crewcraft person@example.org department "Field work"
sudo -u crewcraft crewcraft-server person-detail /var/lib/crewcraft person@example.org manager boss@example.org
sudo -u crewcraft crewcraft-server person-detail /var/lib/crewcraft person@example.org title ""    # you give none any more
sudo -u crewcraft crewcraft-server directory /var/lib/crewcraft                                   # everybody, with tabs
```

People give these themselves too, but cannot change what you gave. A phone number and a location are only theirs to give.
Everybody with an account can read every card. Someone who can no longer use the server is in no list. The audit log says
which detail of whom you changed, not what it says. A server from before this command cannot open data with a card.

People can also give a picture of themselves, which everybody with an account sees. You can take one away that should not be
there; the person can give another:

```sh
sudo -u crewcraft crewcraft-server person-picture /var/lib/crewcraft person@example.org off
```

Pictures are kept with the files and are in every backup. They need file storage to be on, do not count for anybody's
storage, and are at most 64 KB each. The app makes them from the middle of an image and leaves out what a photo says about
itself, such as where it was taken. A server from before this command cannot open data with a picture.

### What people may do

By default everybody may do everything a room lets them do. You can keep some of it to groups of people:

```sh
sudo -u crewcraft crewcraft-server rule /var/lib/crewcraft create-rooms only office,team-leads
sudo -u crewcraft crewcraft-server rule /var/lib/crewcraft send-files except interns
sudo -u crewcraft crewcraft-server rule /var/lib/crewcraft invite-guests nobody
sudo -u crewcraft crewcraft-server rule /var/lib/crewcraft create-rooms everybody      # no rule any more
sudo -u crewcraft crewcraft-server rules /var/lib/crewcraft                            # all of them
sudo -u crewcraft crewcraft-server rules /var/lib/crewcraft person@example.org         # what one person may do, and why
```

| Rule | What it is about |
|---|---|
| `edit-messages` | Changing a message one has sent |
| `delete-messages` | Deleting a message one has sent. Who leads a room, and moderators, still delete what others wrote |
| `create-rooms` | Making a room, a team or a channel, and going on with an imported conversation |
| `urgent-messages` | Sending an urgent message, now or later |
| `send-files` | Sending a file, a picture or a voice message, and putting one in a library |
| `start-calls` | Starting a call and scheduling a meeting. Everybody still joins those of others |
| `invite-guests` | Scheduling a meeting that guests join with a link. It takes `start-calls` too |

There is one rule for each, so none contradicts another, and it is for administrators and moderators too. It counts as soon as
it is set, and when somebody comes into a group or leaves it. What was made, sent or scheduled before stays. A group whose last
person leaves it is gone, and its rules stay: "only" that group is nobody then, until somebody is in it again. A file that
is there already can still be forwarded. The rules are not for [service accounts](#service-accounts), which you allow things one by one.

The app leaves out what somebody may not do, within seconds, and the server refuses it from an older app too. An administrator
sets the rules in the app under "What people may do" (Ctrl+K, "Say what people may do on this server"; on a phone under
Account), and looks up there what one person may do and why. In the command-line chat it is `server-rules`,
`server-rules of <address>` and `server-rules <rule> everybody|nobody|only <group>, <group>|except <group>, <group>`. The audit
log has `rule.set <rule> <for whom>` with their name or as the operator's. A server from before this command cannot open data
in which there was ever a rule.

### Reading the archive

After an [import](IMPORT.md) people find the conversations they were in. A new colleague can be put in all of them:

```sh
sudo -u crewcraft crewcraft-server person-archives /var/lib/crewcraft person@example.org --dry-run   # only counts
sudo -u crewcraft crewcraft-server person-archives /var/lib/crewcraft person@example.org
```

They can read and search every archive room from then on, also what small groups wrote there, and no command takes that
back. One-to-one conversations of others are left out unless you add `--direct`. Rooms that are in use are not touched.
Run it again after a later import. It is in the audit log.

### Moderators

Anybody in a room can report a message to the moderators of the server, once there is one:

```sh
sudo -u crewcraft crewcraft-server person-moderator /var/lib/crewcraft person@example.org on       # or off
```

A moderator reads what the reported message said, who wrote it, where, who reported it and why, and closes the report or
deletes the message for everyone. They do that also for rooms and direct messages they are not in.

A moderator can also list all rooms and direct messages of the server and read any of them, except a person's own notes:
in the app with "Look into any room" under Reports, on the command line with `every-room` and `look <room>`. Under the
members of each conversation the app tells everybody that moderators can do this. Name as moderators only people who may
read everything.

Making a moderator, deleting, closing, each list of rooms and each page of messages read are in the audit log
(`crewcraft-server audit`): `room.list <words>`, and `room.read <room> <first>-<last> in <what the room is called>` with the
numbers of the oldest and newest message read. The entry is written before the answer is sent; when it cannot be written,
the connection ends and the moderator sees nothing.

Someone who starts over (`person-reset`) is no moderator afterwards. For people whose access an external authorizer
decides, its capability `moderate` decides this too, and this command does not ([AUTHORIZER.md](AUTHORIZER.md)). A server
from before this command cannot open data in which someone was made a moderator or a message was reported.

### Administrators

Somebody can look after the people of the server from the app, without a shell on this machine:

```sh
sudo -u crewcraft crewcraft-server person-administrator /var/lib/crewcraft person@example.org on       # or off
```

In the app it is "People of this server" (Ctrl+K, "Look after the people of this server"; on a phone under Account), and on
the command line `server-people` and `server-person`. An administrator lists everybody with an account, added or invited, adds
somebody, makes an invitation for them, sees a person's devices and removes a lost one, lets somebody start over who lost
their password or authenticator, and ends the place of somebody who left. It is what `person-add`, `invite`, `person-devices`,
`person-revoke`, `person-reset` and `person-left` do here. For somebody who left, the app first says what it means: which rooms
get another owner, and which stay theirs. Those rooms are named to the administrator, who need not be in them.

"Rooms of this server" (Ctrl+K, "Look after the rooms of this server"), or `server-rooms` and `server-room` on the command
line, lists the rooms by name or by who is in them, and shows who is in one. An administrator makes somebody there a member,
an admin or an owner, or takes them out, for example when a room's only owner has left. They need not be in the room, and see
nothing that is written there. They cannot put anybody in a room, themselves neither: its owners do that in the app, and
`add-member` does it here. Direct messages, people's own notes and imported archives are not listed. A channel with its team's
people is looked after in the team's General channel. The room keeps an owner who can sign in, and gets a line that names the
administrator.

An administrator also says there how long messages are kept (below), and sets [what people may do](#what-people-may-do).

An administrator cannot change themselves, another administrator or a moderator: do that with the commands here. The app shows
an invitation link once and does not keep it. It names the server as you named it at `first-run`, so people must reach it by
that name and port.

Each change is in the audit log (`crewcraft-server audit`) with the administrator's name: `person.add`, `person.invite`,
`device.revoke`, `person.reset`, `person.left`, `room.role <room> <role> <person>` and `room.remove <room> <person>`. Looking
at rooms is there too: `room.list <words>` and `room.people <room>`; and a change to how long
messages are kept is `retention.set`, as below, and what an administrator does to the look of the app is there as well
([How the app looks](#how-the-app-looks-for-your-organization)). The entry is written first; when it cannot be written, nothing is changed or
shown. Name as administrators only people you trust with every account that has no role: whoever may let somebody start over and invite them
again could take their place, and only the audit log would show it.

Someone who starts over is no administrator afterwards, and nobody is one at first, also not the person named with `--admin` at
`first-run`. For people whose access an external authorizer decides, its capability `administer` decides this too, and this
command does not ([AUTHORIZER.md](AUTHORIZER.md)). A server from before this command cannot open data in which someone was made
an administrator, nor one from before "Rooms of this server" data in which an administrator changed a room.

### Service accounts

A service account is the identity of another program, such as a billing system, that will post into chat under its own
name. It has no password and cannot sign in; each host it runs on is one device with its own certificate.

```sh
sudo -u crewcraft crewcraft-server service /var/lib/crewcraft billing --invitation-file /var/lib/crewcraft-setup/billing.txt
sudo -u crewcraft crewcraft-server service-code /var/lib/crewcraft billing --invitation-file /var/lib/crewcraft-setup/billing-2.txt
sudo -u crewcraft crewcraft-server service-devices /var/lib/crewcraft billing      # number, live or revoked, name
sudo -u crewcraft crewcraft-server service-revoke /var/lib/crewcraft billing 4
sudo -u crewcraft crewcraft-server service-remove /var/lib/crewcraft billing
sudo -u crewcraft crewcraft-server service-join /var/lib/crewcraft billing invoices owner@example.org
sudo -u crewcraft crewcraft-server service-leave /var/lib/crewcraft billing invoices owner@example.org
sudo -u crewcraft crewcraft-server service-read /var/lib/crewcraft billing invoices owner@example.org on      # or off
sudo -u crewcraft crewcraft-server service-post /var/lib/crewcraft helper plans owner@example.org off      # or on
sudo -u crewcraft crewcraft-server service-rooms /var/lib/crewcraft billing
sudo -u crewcraft crewcraft-server service-direct /var/lib/crewcraft helper on      # or off
sudo -u crewcraft crewcraft-server service-look /var/lib/crewcraft helper on      # or off
```

`service` makes the account and an invitation for its first device; `service-code` makes an invitation for one more.
A service has one unused invitation at a time, so a new one replaces the last. A name is 1 to 32 characters of `a-z`,
`0-9` and `-`, starting with a letter, and is never used twice: after `service-remove` the name stays taken, so a new
service can never be mistaken for the old one. These commands, too, work while the server runs.

`service-join` puts a service in a room as a member and `service-leave` takes it out, in the name of one of the room's
owners, as `add-member` does. Nobody can add a service from an app, and `add-member` takes only people; a service is
otherwise only in the rooms made for it by `service notify` and `service room` (below), and in its direct messages. A direct message is refused, because a third member would make it an ordinary room.
`service-remove` also takes the service out of every room it is in, and says how many that was; each room shows that
the service left. If it stops with a room left over (it says which), run it again: it finishes the rooms of a service
that is already removed.

A service that is in a room can post there and cannot read it. `service-read` with `on` lets it read what is written
there from now on, in the name of one of the room's owners, and `off` ends that. The room gets a line that says so, and
the service never sees what was written before that line. A service that leaves the room and is put back has to be
allowed again.

`service-post` with `off` ends that a service posts in a room: it may only suggest messages there (`service suggest`, below),
which a person sends or not. `on` lets it post again. Say `off` before `service-join`, and it never posts there. An admin or an
owner of the room says the same in the app: Members, Change beside the service, "Let it only suggest messages". The room gets
a line either way. It holds whatever role the service has, and for a service that leaves the room and is put back. It
cannot be said of a direct message: whoever does not want the service there takes it out.

`service-rooms` lists the rooms a service is in, one a line: the room's short name, what it may do (`posts`; `reads`, and it
posts; `suggests`; or `reads, suggests`), one of its owners, and the name people see. It is also how to find the room that `service notify`
(below) made for a person, whose short name appears nowhere else.

On the host the service runs on, the `crewcraft` program enrolls with the invitation file and keeps the device's key
and certificate in a new folder (owner-only):

```sh
crewcraft service enroll billing.txt /var/lib/billing/crewcraft "billing host 1"
```

The invitation holds a one-time code, so it is read from the file (or from standard input, with `-`), never from the
command line. If the command fails before the server enrolled anything, the invitation still works.

```sh
crewcraft service check /var/lib/billing/crewcraft
```

`service check` connects as the service and waits for the server's answer. A service does not sign in: its device
certificate is all it has, and the server checks before every request that the device is still good. So the command
fails as soon as the device is revoked or the service removed.

```sh
echo "Invoice 2041 is paid" | crewcraft service post /var/lib/billing/crewcraft invoices invoice-2041-paid
```

`service post` posts the text on standard input in a room the service is in, as a message from `service:billing`. The
apps show such a message as from `billing` with the word Service, so nobody takes it for a person's. The
last argument is a key: your own name for this message, 1 to 64 printable characters with no space. The server makes
the message once for a key. Run the same command again, after a timeout or a crash, and it posts nothing new: it
prints the first message's number and `found`, where the first run printed `posted`. So a program that is not sure
its post arrived can simply send it again. A key stands for one text: the same key with another text is refused, and
nothing is posted. Keys are kept for good, also after someone deletes the message, and each service has its own keys
in each room. Derive the key from what the message is about (a record's number and what happened to it), not from the
time of the attempt, or a retry will post twice.

```sh
echo "Hours of last week" | crewcraft service post /var/lib/billing/crewcraft hours hours-week-41 --file week41.csv --file week41.pdf
```

With `--file`, up to 10 times, the message has these files, in this order and under their own names; the text may then
be empty. A file may be 100 MB, and is sent as it is: what a camera wrote into a photo stays in it. The key stands for the
files too, so the same key and text with another file is refused. A run that finds the message is there already sends no
file again. A service's files count against its storage as a person's do. The server must be as new as the program: an
older one closes the connection, and nothing is posted. The other commands that post have no files.

The command exits with an error and posts nothing when the service is not in the room (or there is no such room; the
two are told apart for no one), when the text is empty or too long for one message, and when the service has posted
more than a person could in a short time. When the server's answer is lost, the command says so and the message may
or may not be in the room: run it again with the same key and text.

```sh
echo "Ticket 118: 45 minutes" | crewcraft service notify /var/lib/billing/crewcraft ana@example.org "After Action" ticket-118-closed
```

`service notify` posts a notice for one person, in a room of their own, so you need not make a room for each person or
put the service in it. Name the person by the address of their account, then the room, then a key, which works as it
does for `service post`. The first notice makes the room; later ones with the same room name go to the same room. The
person owns it: they can add others, and they can take the service out, after which its notices for that room are
refused. If the person leaves the room, the next notice makes them a new one, because the old one is no longer theirs.
A service has its own rooms: two services that use one name for one person make two rooms. It can make 8 for each
person, so do not put a date or a number in the room's name.

```sh
sudo -u crewcraft crewcraft-server service-notice-room /var/lib/crewcraft billing ana@example.org "After Action" --pin
```

The operator can have that room there before the first notice, so that the person can find it, or write in it. With
`--pin` it also goes to the top of their list, unless they changed a setting of that room themselves, such as unpinning
it: that stays. So it is safe to run again, for one person or for all of them in a loop. The person must have an account
or be named with `person-add`. If they have left the room, nothing is made. The audit log says for whom a room was made
or pinned.

`service notify` exits with an error and posts nothing when nobody with that address has an account they can use
(someone who was invited and has not enrolled a device yet has none), when the person took the service out of the room,
or for a reason `service post` is refused.

```sh
crewcraft service room /var/lib/tickets/crewcraft ticket-118 "Ticket 118: no heat" ana@example.org bo@example.org
```

`service room` makes sure that there is a room for a record in another system, such as a ticket, and that the people
named are in it. The record is your own name for it, 1 to 64 printable characters with no space; the server only
compares it. The first time, the server makes the room with the name given, owned by the first person named who has an
account they can use. After that it finds the same room, whatever its name is by now, and puts in anyone newly named.
So a program can run the same command each time a ticket is opened, and it needs to keep nothing. It prints:

```
records.ticket-118-no-heat.5ad1c0f27e33b816 made
absent cy@example.org
```

The first line has the room's short name, for `service post`, and `made` or `found`. Then comes one `absent` line for
each person named who is not in the room: someone with no account they can use, or someone who left or was taken out.
The service does not put a person back whom it has put in before, or whom someone took out.

The service is an admin of the room, which lets it put people in; it can still post there and nothing more, and reading
takes `service-read` as in any room. An owner can make it a member, after which it puts nobody in, or take it out, after
which the command is refused. A record belongs to one service: two services that use one name for it have two rooms. A
service can make 200 rooms in a day.

```sh
crewcraft service link /var/lib/tickets/crewcraft records.ticket-118-no-heat.5ad1c0f27e33b816
```

`service link` prints a link to a room, or to one message in it when its number follows, for a button or an email. It
asks the server nothing. The link is `crewcraft://open?server=<host:port>&room=<short name>&message=<number>`, each value
percent-encoded, and `message` left out for the room. It gives nobody access: it opens in the app of someone who is in the
room, and tells anyone else that they are not. In a CrewCraft message it is a link too. The Windows installer and the
`.deb` register it, so it also opens from an email or a web page there, as on Android and iPhone; an AppImage only where the desktop was told of it.

```sh
crewcraft service read /var/lib/billing/crewcraft invoices 0
echo "Billed: 2 h" | crewcraft service reply /var/lib/billing/crewcraft invoices 118 bill-118
```

`service read` prints the messages of a room the service may read that were posted, edited or deleted after a position:
0 the first time, and after that the `next` it printed last. Each message is one JSON object on a line of its own, as it
is now, in the order of the last change:

```json
{"author":"ana@example.org","changed":121,"deleted":false,"edited_ms":1800000060000,"files":false,"message":118,"parent":null,"posted_ms":1800000000000,"quoted":null,"revision":1,"text":"2h at Smith"}
{"from":97,"more":false,"next":123}
```

| Field | What it is |
|---|---|
| `message` | The message's number in the room. |
| `changed` | The position of its last change: the message itself, an edit or its deletion. |
| `revision` | How many times it was edited. |
| `posted_ms`, `edited_ms` | When it was posted and last edited, in Unix milliseconds; `null` for never edited. |
| `deleted` | It was deleted. The line is still there, without text. |
| `files` | It has files. Their names and contents are not shown. |
| `author` | The person's address, or `service:` and a service's name. The service's own messages are listed too. |
| `parent`, `quoted` | The number of the message it answers in a thread, and of the one it quotes. |
| `text` | What the author wrote, markup included. |

The last line says how to go on. Keep `next` and give it as the position the next time; when `more` is true there is
more to read now. Going by position rather than by time means that nothing is missed or printed twice, whatever the
clocks say: keep `next` only once you have dealt with the lines before it. `from` is where the service's reading began.
When it is larger than the position you gave (other than 0), reading was ended and allowed again in between, and what
was written in that time is not shown.

`service reply` posts the text on standard input as an answer to one message, which it quotes. The key works as it does
for `service post`, and stands for the message quoted as well as the text. The service must be allowed to read the room,
and the message must not be deleted; asking again for a reply that was made finds it even so.

```sh
crewcraft service rooms /var/lib/helper/crewcraft
crewcraft service news /var/lib/helper/crewcraft /var/lib/helper/places.json follow
```

A program that answers people, such as a bot, need not know the rooms it is in. `service rooms` prints them, one JSON
object a line: `room` (the short name), `name` (what people see), `direct` (whether it is a direct message with the
service), `reads` (whether the service may read it) and `position` (where the last change is, or `null` for a room it may
not read).

`service news` prints what is new in every room the service may read. A line is as `service read` prints it, with the
message's `room` and `direct` added, and without the service's own messages, so that a bot does not answer itself. The command keeps
where it is in each room in the file you name, which it makes the first time; use one file for one running command. It
ends when it has printed what there is. With `wait` as the last word it waits until there is something, prints it and
ends; with `follow` it goes on until it is stopped. Something new is printed about 2 seconds after it was written.

The place is kept after the lines are printed. A command that is stopped in between prints them again the next time, so
nothing is missed: answer with `service reply` and a key made from the message's number, and no answer is made twice. Two
more lines can come: `{"missed":true,"room":...}` when reading was ended and allowed again, so that what was written in
between is not shown, and `{"again":true,"room":...}` when the server was restored from an older copy, after which the
room's messages come from the start again.

With `wait` and `follow` the command outlasts a restart of the server or the network: it says on standard error that it
is not connected and tries again, at most a minute apart. A server that no longer admits the service cannot be told from
one that is away, so watch for that line; `service check` says which it is.

```sh
echo "You have not logged Friday yet." | crewcraft service direct /var/lib/helper/crewcraft ana@example.org friday-ana
```

People can write to a service as they write to a person, once you say so with `service-direct ... on`. They find it by its
name when they start a direct message, where the app shows it as "helper (service)", and what they write there reaches the
service through `service news`, with `direct` true. The service reads that room from its start without `service-read`, and
the room says so. A service still cannot be put in anyone's group from an app.

`service direct` posts the text on standard input in the direct message with one person, and makes it if there is none;
the key works as it does for `service post`. The person owns the room and can take the service out, after which `service
direct` is refused until they start a direct message with it again. After `service-direct ... off` nobody finds the service
and it starts no new direct message; those there are go on. A service can start 200 in a day.

A service can also suggest a message to a person, for a room that both are in:

```sh
echo "Yes, Friday at 8 works." | crewcraft service suggest /var/lib/helper/crewcraft ana@example.org plans friday --answers 41 --note-file why.txt
crewcraft service suggestions /var/lib/helper/crewcraft
```

Ana sees it above her message box, with the message it answers and the note, and nothing is sent unless she sends it: as it
is or changed, now or at a time. It is then her message, in her name, and the room is not told that a service wrote it. The
note, up to 2048 bytes from a file, is for her alone. It takes a direct message of the two: she has the last word there, and
with it her suggestions from that service end too. The service must be in the room, and may answer only a message it may
read. At most 40 suggestions wait for one person.

`service suggest` prints the suggestion's number and `suggested`, or `found` when the key made it before. A service cannot
change one: `service suggestions <store> withdraw <number>` takes it back, and another key makes another. `service
suggestions` prints the last 100, the newest first, one JSON object a line, with `state`: `waiting`, `later` (she sends it at
a time, or it could not be sent then), `sent` or `dropped`. What she changed is not told; a service that may read the room
reads it there. She gets no notice outside the app for a suggestion, so write to her with `service direct` too when it is
urgent.

A service can also read rooms it is not in, for a program that watches over all of them, once you say so with `service-look
... on`:

```sh
crewcraft service look /var/lib/helper/crewcraft rooms            # or: rooms <words in a name or an address>
crewcraft service look /var/lib/helper/crewcraft room plans 118   # what came after message 118; without a number the newest 50
```

It sees every room, archives too, but no direct message and nobody's own notes, and it cannot write there. This is what a
moderator can read, less the direct messages, so give it only to a program you would make a moderator. Under the members of
each room the app tells people that a service can do this, from the next time their app connects. Each list and each page of
messages is in the audit log under the service's name (`room.list`, `room.read`) before it is sent, so do not ask every few
seconds: once a minute, `rooms` and then the rooms with a newer `last_ms`. An edited or deleted message does not come again.
A room prints one line `{"room":...,"name":...,"members":...,"archive":...,"last_ms":...}`, the one with the newest message
first; a message `{"message":...,"posted_ms":...,"author":...,"text":...}`, the oldest first, and then one line
`{"older":true}` when there are older ones that were not asked for.

When the server refuses to show a room, `service read` and `service look` print `{"refused":code}`, with a code from the table below, and
exits with an error.

When the server refuses a post, a notice, a room, a reply or a suggestion, the command also prints `refused` and a code on standard output,
for the program that runs it:

| Code | Why |
|---|---|
| 1 | There is no such room, or the service is not in it. For `service look`: there is no such room, or it is a direct message. |
| 2 | Too many posts in a short time. Try again in a moment. |
| 3 | The room takes no posts from the service: it is archived, or the service may only suggest messages there (`service-post`). For a notice or a record's room: the service was taken out of the room. For `service direct`: the person took it out, or people may not write to it. For `service read` and `service reply`: the service may not read the room. For `service look`: the service may not read rooms it is not in. For `service suggest`: the two have no direct message. |
| 4 | The text is empty or too long. |
| 5 | For a reply or a suggestion: the message it answers is deleted, or not one the service may read. For `service suggestions ... withdraw`: it does not wait any more. |
| 13 | The key was used for another text, or for a reply to another message. |
| 17 | For `service read`: the position is past the room's last change. It is from another room, or the server was restored from an older copy. Read from 0 and compare. |
| 20 | Nobody with that address, or for `service room` none of those named, has an account they can use. For `service suggest`: that person cannot write in that room. |
| 21 | A room cannot have that name. |
| 22 | The service has as many rooms for that person as it may make. For `service direct`: it started 200 in the last day. For `service room`: it made 200 in the last day. |
| 25 | For `service room`: the room has no space for everyone named. |
| 26 | The key, or the record's name, is not 1 to 64 printable characters. |
| 29 | For `service suggest`: 40 wait for that person already. |

Any other failure prints nothing on standard output: the message may or may not have been posted, so run the command
again with the same key and text.

A service may post, write to a person, suggest a message to one, make sure a record has its room, list the rooms it is in, read a room it was allowed to read, and read rooms it is not in where the operator allows that,
and nothing else: every other request is refused. It cannot edit or delete what it posted, or attach or download a file.

A host's certificate lasts 90 days. From day 60, every service command but `service enroll` asks the server for the next
one when its own work is done, and saves it in the store folder in place of the old one; it says so on standard error.
So a service that runs one of them at least once in those 30 days never runs out, and nothing has to be scheduled for
it. A service that posts rarely can run `service check` once a week from a timer. If the certificate could not be
renewed, the command still succeeds and prints a warning, and the next command asks again. A host whose certificate did
run out is enrolled again with `service-code`. A service has no sign-in, so its certificate alone gets the next one:
when a host is lost or retired, revoke its device with `service-revoke` at once.

What you do to a service is written to the server's audit log, whether a server is running or not: making it, showing an
invitation for it, revoking a device, putting it in a room or taking it out, letting it read a room or ending that, letting
people write to it or ending that, and removing it. A device that a service enrolls is recorded too, as done by the service. Read the log, and check that
nobody changed it, with:

```sh
sudo -u crewcraft crewcraft-server audit /var/lib/crewcraft
```

When an admin or an owner of a room deletes a message someone else wrote, the log says who did it, in which room, which
message (its number in the room) and who wrote it, never what it said. Deleting your own message is not in the log.
Reading what someone else's message said before it was edited is recorded the same way, as `message.versions`.

A post is not in the log (the message is the record), and neither is a request the server refused (section 5 counts
those). Invitations for people
(`person.invite`), and rooms and members you change with `room`, `add-member` and `remove-member`, are in it since T507.

On Windows the server has no control socket yet: stop the service, run the commands, and start it again. Otherwise they
say the folder is in use. The same message on Linux or macOS means the server could not open its control socket (it
says why when it starts; a data folder path longer than about 100 characters is too long for one) or another command
is running. `first-run` warns when the folder's path is too long for the socket (the limit is 103 bytes for the whole
socket path on macOS, 107 on Linux); choose a shorter folder, such as `/var/lib/crewcraft`, before the server goes live.

#### Webhooks

A program that can only send an HTTP request, such as a monitor, a build or a form, posts in a room with a webhook. The chat
server has no part in it and stays dark: the requests are answered beside a service account, wherever that is enrolled, and
posted as that service. Give a source that should have a name of its own in the room a service of its own.

```sh
crewcraft service webhook /var/lib/helper/crewcraft add monitor alerts --text /alert/title --text /alert/message
crewcraft service webhook /var/lib/helper/crewcraft listen 127.0.0.1:8190
```

`add` prints the end of the address, 32 random letters and digits, once: the store folder keeps only its hash. The sender's
address is then `http://127.0.0.1:8190/<the end>`. Whoever has it can post in that room and do nothing else. `list` prints
each webhook's name, room and places; `remove <name>` ends one, also while `listen` runs. The service must be in the room.

A request is a `POST` with

- plain text (`Content-Type: text/plain`): all of it is the message; or
- JSON (`Content-Type: application/json`): the message is the text or number at each place given with `--text`, one on a
  line. A place is a JSON pointer, such as `/alert/title`, or `/items/0/name` for the first of several. Without `--text` it is
  `/text`.

For example `curl -H 'Content-Type: text/plain' --data-binary 'Disk almost full' http://127.0.0.1:8190/<the end>`.

The answer is JSON:

| Status | What it says | Send it again? |
|---|---|---|
| 200 | `{"message":number,"found":false}`: posted. `found` is true when it was there already, by its key | no |
| 400, 405, 413, 415 | `{"error":...}`: no text, not JSON, too long, not a `POST`, or sent as a form | no, not as it is |
| 403 | The room takes no messages from the service: it is not in the room, or the room is archived | no |
| 409 | The `Idempotency-Key` was used for another text | no |
| 429 | Too many messages in a short time | yes, in a moment |
| 503 | The chat server did not answer | yes |

A sender that may send the same thing twice gives it an `Idempotency-Key` header of its own choosing: the message is there
once, however often it is sent. Without one, a request that got 503 may have been posted, and sending it again may post it
twice. Nothing is kept for later: what is not sent again after a 503 is lost.

A request with a wrong address gets no answer: the connection closes. So does one that a web page sends. `listen` writes one
line for each message to standard error, with the webhook's name and what became of it, never the text or the address. It
asks the chat server at its start and once a day whether it still answers the service, says so, and renews the host's
certificate when that is due. Run it as a systemd service, as section 3 does
with the server.

What is sent to `listen` is not encrypted, so it takes only an address of its own computer. For senders on other computers, put
a reverse proxy that has a TLS certificate in front of it, on the same computer, and better still one that asks each sender for
a certificate of its own. When the proxy runs on another computer or in another container, `--behind-proxy` lets `listen` take
any address; then nothing but the proxy may be able to reach that port. Proxies often write the addresses that were asked for
to their log: switch that off for this one, or keep the log as you would keep a password.

#### Email into a room

A room can have an email address: what the people named for it write there is posted in the room, with the files. As with
webhooks, the chat server has no part in it. The mail server that already receives for your domain hands the mail to `crewcraft
service mail`, which runs where a service account is enrolled and posts as that service. The service must be in the room.

```sh
crewcraft service mail /var/lib/helper/crewcraft add alerts alerts --from @example.org --from monitor@example.com
crewcraft service mail /var/lib/helper/crewcraft listen 127.0.0.1:2525
```

`add` takes what stands before the `@` of the new address, the room, and who may write to it: single addresses, or everybody
at a domain. `list` prints them; `remove <name>` ends one, also while `listen` runs.

Then tell the mail server to pass mail for those addresses on, over SMTP, to where `listen` runs: a transport for a domain of
their own, such as `rooms.example.org`, is the simplest. Only the same computer may connect. For a mail server on another one, name it:
`listen 192.0.2.10:2525 --from-server 192.0.2.25`, once for each. That connection is not encrypted, so keep it inside your own
network.

**Let the mail server refuse forged mail first.** `service mail` looks at the sender the mail itself names (`From:`) and believes
it. Whether that is true only the mail server can tell, with SPF, DKIM and DMARC. If it lets forged mail through, anybody can write
to the room.

The message is the subject, the sender, and the words of the mail, from its HTML when it has no plain text. Of a mail that is too long
for a message the beginning is posted, and all of it goes along as `mail.txt`. At most 10 files go along; the message says how many
did not, also when the service's storage is full. A mail is at most 36 MB, which is files of about 25 MB. An `@name` in a mail calls
that person, as in any message.

| The mail server is told | When | It then |
|---|---|---|
| 250 | It is posted, or was already: a mail is there once, by its `Message-ID` | is done |
| 451, or the connection closes | The chat server does not answer, or takes no more for a moment | brings it again later |
| 550, 552, 554 | No such address, a sender who is not named for it, a room that takes nothing from the service, or too large | tells the sender |

Nothing is kept here: the mail server has a mail until it is posted. `listen` writes one line for each mail to standard error, with
the name of the address and what became of it, never what it says or who sent it. It shows itself to the chat server as the webhooks'
`listen` does. It sends no mail, so nothing can be relayed through it.

### How the app looks for your organization

A file `appearance.toml` in the data folder gives the apps of everybody who signs in your organization's name, a theme and the
colors to begin with. The folder `themes` beside it holds themes of your own, one `.toml` file for each. `logo.png` there is
your logo: a PNG picture of at most 640 by 160 pixels and 64 KiB, which stands before the name in the title bar and above
the sign-in page. Choose one that is easy to see on light and on dark colors; its see-through parts stay see-through.

```toml
[appearance]
organization = "Example Org"       # shown in the title bar
theme = "example-org"              # the id of a theme in `themes`, or of one that every app has
mode = "system"                    # as the device is set ("system"), "light" or "dark"

[theme-groups]                     # optional: a theme that is not named here is for everybody
example-org-night = "night-shift"  # groups of people with commas between them
```

An administrator sets all of this in the app instead (Ctrl+K, "Set the look of the app for everybody", or on a phone under
Account): the name, the logo, the theme and the colors to begin with, and who may use a theme. A logo is made of any PNG, JPEG,
GIF or WebP picture up to 8192 pixels a side, and shown on light and on dark before the server gets it. "Add a theme" takes a theme file on
their computer and shows it in their own window first; the server gets it when they say so, and a file with the id of a theme
that is there takes its place. A phone adds no theme and no logo. In the command-line chat it is `server-look`, which says how it is now,
`server-look name <name>|none`, `server-look theme <id>|none`, `server-look colors device|light|dark`,
`server-look logo <picture file>|none`, `server-look add <theme
file> [| <group>, <group>]`, `server-look for <id> everybody|<group>, <group>` and `server-look remove <id>`. The app writes the
same files, so both ways can be mixed, but comments in `appearance.toml` are gone afterwards. While the files do not check out,
the app changes nothing. The audit log has `look.set <name> <theme> <colors>`, `look.logo <size>`, `theme.add <id> <groups>`, `theme.for <id>
<groups>` and `theme.remove <id>`.

`crewcraft-server look /var/lib/crewcraft` says what the files come to, or what is wrong with them. They count without a
restart: an app asks when it connects and every ten minutes, and changes its look while it is open. It keeps what it got, so
its sign-in page looks the same the next time. Somebody who signs in on a device for the first time sees it once they are in.

- A person can still choose other colors and another theme under "Display", and that goes before what is set here.
- A computer that has an `appearance.toml` of its own in the app's data folder goes by that one. The server's themes can be
  chosen there too.
- A theme for some groups reaches only the apps of their people, and the others are not told of it. When `theme` names it,
  the others begin with the app's own theme.
- There can be eight themes, each of 64 KiB at most. A theme that is hard to read is refused, with the two colors that are too
  close. Start from one that every app has: `crates/theme/themes/` in the source, with an id of your own.
- The apps get a theme file as it is, with what its comments say.
- A server does not start with files that do not check out. A server that is already running goes on with what they said
  before and writes the reason to its log.
- An app from before this, and a guest's page, look as they did.

### Which version of the app people need

A file `apps.toml` in the data folder tells the apps that sign in which version they should have. It has one section
for each platform: `windows`, `macos`, `linux`, `android` and `ios`.

```toml
[windows]
newest = "2026.12.26"                          # the version you give people now
required = "2026.12.20"                        # optional: the oldest version that may still be used
get = "https://chat.example.org/get-crewcraft" # optional: where people get it; https only
```

An app older than `newest` shows a line that a newer version is available, which the person can put off. An app older
than `required` shows only that it must be updated, in place of the chat, as soon as its person is signed in, not in a
call, and has no files on their way. Its Update button opens `get`, unless the app can update itself (the next section). On a
phone, make `get` the app's page in the store, which opens in the store's own app. Raise `newest` and `required` for a phone
only once the store gives out that version. Set `required` to the same version as `newest` to have everyone on the
newest version before they go on. Put a platform's new version where `get` leads before you raise `required`, or its
people are told to update to something they cannot get yet.

The file counts without a restart: an app asks when it connects and every ten minutes. A server does not start with a
file that does not check out, and it says which line is wrong; a server that is already running goes on with what the
file said before and writes the reason to its log. Without the file no app is told anything, and an app that cannot ask
stays open. This keeps old versions out of use by their own screen. It does not make the server refuse an app that hides
its version.

### Hand out new versions of the desktop app yourself

The server can hold the desktop packages of a release and give them to the apps that sign in, so nobody needs a web page
to get them. Put the release's packages in one folder with its signed manifest, `crewcraft-<version>.release.toml`, and
the signature, `crewcraft-<version>.release.toml.sig`, and give the server that folder:

```sh
sudo -u crewcraft crewcraft-server app-release /var/lib/crewcraft /srv/crewcraft-2026.12.31
```

The command checks the signature against the release keys this server was built with, and each package against the
manifest, and keeps a copy in `app-releases/<version>` in the data folder. Nothing is kept of a release that does not
check out. It says which systems it has a package for and which packages were not in the folder. It works while the server
runs, and the apps learn of the new version within ten minutes.

- A system that `apps.toml` says nothing about gets the newest version the server holds for it. The oldest version that
  may still be used is then the release's own `min-client`.
- For a system that is in `apps.toml`, that section counts and nothing else. Name an older version there to hold a new
  one back.
- The apps check the release again with the keys they were built with, so a server can give them nothing that was not
  signed with a release key.
- To take a version back, remove its folder. Apps that have it already keep it: an app never goes back to an older one.
- An app that cannot update itself still has the page that `get` names.
- `app-releases` is not in the server's backups, because the release can be given to a server again.

An app gets its package while its person works, at times when no other file is on its way and they are in no call, and goes
on where it was after a lost connection. When all of it is there the app says so, with a **Restart and update** button:
the app closes, is updated and starts again, and its device, its settings and an unsent message stay. The person can put it
off with **Later**, unless their version may no longer be used.

| Installed from | What **Restart and update** does |
|---|---|
| The Windows installer | Runs the new installer. Windows asks for an administrator's permission. |
| The AppImage | Puts the new file where the old one is, under the same name. |
| The macOS disk image | Puts the new app where the old one is. The app must have been moved out of the disk image. |

This works only when the person may write where the AppImage or the macOS app is, and on Windows for an app in `Program
Files`. Any other app shows the line of the section above: one from a Linux package, which the system's own updates
replace, one on a phone, which its store updates, and one built from source, which has no version.

### Where people's feedback goes

With a file `feedback.toml` in the data folder the apps have a Feedback button, and what people write there goes to the
service it names, such as a help desk. Without it there is no button.

```toml
[feedback]
url = "https://feedback.example.org/submit"   # https only
project = "crewcraft"                         # optional: what the service calls this app; this is the default
bearer-token-file = "feedback.token"          # optional: sent as "Authorization: Bearer ..."
ca-bundle = "feedback-ca.pem"                 # optional: trust only these authorities, not the public ones
client-certificate = "feedback-client.pem"    # optional, with client-key: this server's own certificate
client-key = "feedback-client.key"
```

The files it names are in the data folder too; the token and the key must be readable only by the server's account. A
server does not start with a file that does not check out. Restart it after a change.

For each report the server sends one `POST` with a form (`multipart/form-data`). The header `X-Feedback-User` has the
address of the person, who is signed in to this server.

| Field | What it is |
|---|---|
| `project` | The name in `feedback.toml`. |
| `kind` | `bug` or `feature`. |
| `severity` | `low`, `medium`, `high` or `critical`: a little, annoying, I cannot do my work, nobody can use it. An idea is `low`. |
| `title`, `description` | What the person wrote, at most 200 and 4,000 characters in the app. |
| `app_route` | The part of the app they were in, such as `Files`; never a room or a person. |
| `agent_version`, `os` | The version of the app and the system it runs on. |
| `screenshot` | Only if they chose to send it: a picture of the CrewCraft window, a PNG file of at most 900 KiB. |

A status of 200 to 299 means that it arrived; if the answer is JSON with a `report_id`, the person sees that number. 429
means too many, and 400, 413 or 422 that it is refused, with the reason as text, which the person sees. With any other
answer, or none within a few seconds, they are told that it did not arrive and can send it again, and the server's log
says what was wrong with the service, not what the report was about. The server keeps nothing of a report. One person
can send 10 an hour.

### Which links are looked behind

With a file `previews.toml` in the data folder a message shows what is behind its first link: the title of the page, what
it says of itself, and its site. Without it no message does, and the server asks no page for anything.

```toml
[previews]
hosts = "example.org, *.example.org, wiki.example.org:8443"   # the sites, with commas between them
private-addresses = "yes"       # optional: also sites that are not on the public internet; "no" is the default
ca-bundle = "previews-ca.pem"   # optional: trust only these authorities, not the public ones
```

`*.example.org` is every name that ends in `.example.org`, and not `example.org` itself. A site is meant with the port it
is listed with, which is 443 when there is none. A server does not start with a file that does not check out. Restart it
after a change.

The server asks for the page, not the app, so a site learns that somebody wrote or read a link to it, and nothing about
who: it gets the address of the page and no name, cookie or device. It asks once, and shows everybody the same for a day.
A page that could not be read is left alone for ten minutes. Nothing of it is kept on disk.

- Whoever signs in to this server can have it ask any page of a listed site, and reads the title and the short text that
  come back. List an inside site only when all of them may know those, and only when asking for a page there changes
  nothing.
- Only `https` pages are read, and of each the first 256 KiB, within ten seconds. A page that sends the reader on is
  followed three times at most, and only to a listed site.
- A listed name that leads to a private address, such as one of your own network, is not asked unless `private-addresses`
  says so.
- A page that needs a sign-in, that says nothing of itself in its HTML, or that is not in UTF-8 has nothing to show.

There is no health check for it: the sites are not part of this server, and a message is as good without a card.
`crewcraft-server run` prints a line when the file is there.

### Let guests in from the internet

People without an account can join a meeting from their browser ([MEETINGS.md](MEETINGS.md)), with a link that
the app shows to whoever schedules the meeting. This is off until `guests.toml` is in the data folder:

```toml
[guests]
listen = "0.0.0.0:443"
host = "meet.example.org"          # as in the links; with :port when it is not 443
certificate = "guests.pem"         # a certificate browsers trust, with its chain
key = "guests-key.pem"             # its key, readable by the server's account only
page = "guest-page"                # the folder from `cargo xtask guest-web`
# connections = 256                # at once, over all guests
# connections-per-address = 32     # of these, from one address
```

Names without a folder are in the data folder. A file that does not check out stops the server at its start, with the
reason.

- **It is a listener of its own**, with its own name, port and certificate. The one for staff does not change, and
  answers only enrolled devices.
- **Strangers get nothing.** The server answers only who comes with the link of a meeting, while that link is good.
- **Put a new certificate in place of the old** when it is due, for example from your ACME client. The server takes it
  within a minute. The `guest_entrance` check of `health` fails a week before it ends, and when the files cannot be used.
- **`guest-gate.key`** appears in the data folder. Keep it secret, and in the backup. To turn away every link sent out so
  far, delete it and start the server again.
- **Look at it from outside** with `tools/dark-probe.sh meet.example.org`. It sends what a stranger might send and fails
  when any of it gets an answer.

## 5. Watch its health

```sh
sudo -u crewcraft crewcraft-server health /var/lib/crewcraft
```

It prints one line of JSON and exits non-zero when anything failed, so a timer or a monitoring agent on the server can
raise the alarm:

```json
{"checks":{"accounts":{"state":"ok"},"audit":{"state":"ok"},"authorizer":{"state":"not configured"},"disk":{"state":"ok"},"feedback":{"state":"not configured"},"guest_entrance":{"state":"not configured"},"identity_provider":{"state":"not configured"},"listener":{"state":"ok"},"media_server":{"state":"not configured"},"rooms":{"state":"ok"}},"status":"ok"}
```

| Check | What it shows |
|---|---|
| `accounts`, `rooms` | The running server's two stores took their last change, and their files on disk are the ones it has open, at the length it wrote. |
| `disk` | A record written to the data folder, synced and read back. It uses a file of its own (`health.probe`, removed again), never the stores. |
| `audit` | The audit log (section 4) checked out when the server started, every action since then was recorded, and the file is as long as the server left it. A damaged log never stops an action, because revoking a device matters more than the line about it: the command says that it was not recorded, and this check fails until the log is dealt with and the server started again. |
| `listener` | The address the server listens on, tried from this machine, answers with a certificate clients accept: signed by this server's root, for its name, not expired. DNS, port forwarding and firewalls need a check from outside. |
| `identity_provider` | With `identity.toml`: the provider's discovery document and signing keys, fetched now rather than from a cache. |
| `authorizer` | With an `[authorizer]`: it answers a question with a decision ([AUTHORIZER.md](AUTHORIZER.md)). |
| `media_server` | With a `media.toml` ([CALLS.md](CALLS.md)): people can join calls. The media server is asked what it is asked for everyone who joins, and takes this server's credentials. Nobody is added to a call. It also fails when a certificate between the two servers ends within 7 days (or within the last quarter of a shorter life), while calls still work; the detail says so. That people reach the media server's UDP port needs a check from outside. |
| `feedback` | With a `feedback.toml` (section 4): the service can be reached. It is asked for the address with `GET`, without a report, so an answer such as 405 will do. It fails for 401, 403 and 500 or above, and from a report that the service refused with 401 or 403 until it takes one or the server starts again. |
| `guest_entrance` | With a `guests.toml` (section 4): the certificate that guests' browsers see can be read, fits its key and the host, and lasts another 7 days (or the last quarter of a shorter life). That the port can be reached needs a check from outside. |
| `server` | Appears only when no running server gave a report: none is running, it is an older version, it is too busy to answer, or it could not open its control socket (section 4). |

A failing check has a `detail`. One that hangs is reported as failing, with the results of the others. When several hang
the command can take about 20 seconds, so give a monitoring job a time limit of 30. The command asks over the control
socket, so it works only as the server's own account, and nobody on the network can ask. It is not available on
Windows. Every few minutes is often enough: each run asks the provider, the authorizer, the media server and
the service for feedback.

When a running server answered, the report also has `service_refusals`: how many requests of each service account
(section 4) it refused since it started, by reason. A service is a program, and a program that is refused does not
look at a screen, so this is where to see that one keeps asking for something it does not get:

```json
"service_refusals":{"billing":{"no_such_room":12,"conflict":1}},"service_refusals_not_shown":0
```

| Reason | What the service asked for |
|---|---|
| `no_such_room` | A post to, or a read of, a room it is not in or that does not exist. |
| `conflict` | A post or a reply with a key it already used for another. |
| `rate_limited` | More posts than a person could make in a short time. |
| `bad_key`, `bad_text` | A post whose key or text the server does not take. |
| `no_such_message` | A reply to a message that is deleted or that it may not read. |
| `past_end` | A read after a position the room has not reached. |
| `no_such_person` | A notice for someone who has no account they can use here. |
| `bad_name`, `too_many_rooms` | A notice in a room with a name no room can have, or in a ninth room for one person. |
| `not_allowed` | Something a service may not do at all, which is anything but posting and reading; a read or a reply in a room it may not read; a notice in a room its person took the service out of; or a direct message to someone who did so, or from a service people may not write to. |
| `no_storage` | A post the server could not write to disk. The `rooms` or `disk` check usually fails with it. |

A reason shown as `code_` and a number is one this list does not name yet. The counts are informational: they fail
no check and do not change the exit status, so watch the numbers themselves if you want an alarm. They are kept in
memory only and start at zero when the server starts. The services with the most refusals are shown first; when
there are too many to fit the answer, `service_refusals_not_shown` says how many were left out. A report with no
`service_refusals` at all means no running server answered, not that nothing was refused.

## 6. Back up and restore

```sh
sudo -u crewcraft crewcraft-server backup /var/lib/crewcraft /srv/crewcraft-backups/2026-12-27
```

This copies everything in the data folder into a new folder and then checks the copy: it opens it as a server would, and
reads every uploaded file. The server can go on running and people notice nothing. The new folder appears under its name
only when the copy opened, and an existing one is never changed, so give each backup a name of its own, such as the
date. The folder it goes into must exist and be writable by the server's account. While it works, the copy is called
`<name>.part`; one of those that stays behind is from a run that was cut off, and can be removed.

- **Run it every day** (cron or a systemd timer) and look at the exit status: zero only when all is well. When an
  uploaded file was already damaged or missing, the backup is made, the command names the file, and it fails. When a
  journal is damaged, there is no backup, and the command says where the damage starts: see "A damaged journal" below.
  A last record that was not written to its end is no damage: the server had not confirmed it to anyone, and the command
  says that it left it out.
- **Keep a copy on another machine.** A backup is an ordinary folder. Whoever has it has every message and the server's
  keys, and can pose as your server, so encrypt it and keep it as private as the data folder. Each backup is a full
  copy, and old ones are yours to remove.
- What `identity.toml` or another setting names outside the data folder is not in the backup.

To put a backup back, stop the server, move the data folder away, and restore under its name:

```sh
sudo systemctl stop crewcraft-server
sudo mv /var/lib/crewcraft /var/lib/crewcraft-before
sudo install -d -o crewcraft -g crewcraft -m 0700 /var/lib/crewcraft-restore
sudo -u crewcraft crewcraft-server restore /srv/crewcraft-backups/2026-12-27 /var/lib/crewcraft-restore/data
sudo mv /var/lib/crewcraft-restore/data /var/lib/crewcraft
# first repeat what was taken away from people since the backup, see below
sudo systemctl start crewcraft-server
```

`restore` makes the same checks, so restoring into a spare folder is also how to find out whether an old backup is still
good. Do that now and then.

A restored server is where it was at the time of the backup. Messages and files from after it are gone. So are changes to
people:

- **Someone you removed, or a device you revoked, after the backup has access again.** Repeat those commands before you
  start the server; the old folder's audit log lists them (`crewcraft-server audit /var/lib/crewcraft-before`). What people
  removed themselves under "Your devices" is not in that list.
- People and devices that joined after the backup have to be invited again.
- Apps that were open go on with the restored rooms by themselves. A service that reads a room may get code 17 (section
  4).

### A damaged journal

`rooms.journal` and `accounts.journal` hold everything that was said and everyone who may sign in. Each record in them
carries a checksum. When a record is damaged (a failing disk, or something else that wrote to the file), the server does
not start, and it leaves the file as it is and names the place.

- Put the last backup back, as above, and look at the disk.
- If there is no backup, or it is too old, save what comes before the damage in `rooms.journal`:
  `crewcraft-server restore /var/lib/crewcraft-before /var/lib/crewcraft-restore/data --up-to-damage`. Everything written
  to the rooms from the damaged place on is missing from that copy, also what is whole, because later records build on
  earlier ones. The command says how many bytes that is. Keep the damaged folder.
- For `accounts.journal` there is only the backup. A part of it could let somebody in again who was removed.

A last record that is not whole is something else. That is what a power cut leaves, nobody was told that it was saved, and
the server leaves it out and goes on. It says so when it starts.

## 7. Check that it is dark

From another machine, a client without an enrolled certificate gets nothing:

```sh
openssl s_client -connect chat.example.org:7443 -servername chat.example.org </dev/null
```

The handshake ends with "unexpected eof"; no application data is ever sent.
