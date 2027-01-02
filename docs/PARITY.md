# Feature parity with Microsoft Teams

CrewCraft aims to do what people use Microsoft Teams for, so that a team can move over without relearning its daily
work. Parity means the same jobs done the same way: the same layout and workflow (REQUIREMENTS 2.20), not the same name,
icons or colours, and nothing copied. Microsoft and Microsoft Teams are trademarks of Microsoft Corporation, named here
only to describe the comparison.

`Status`: `done` (behaviour proven by tests and, where people and devices are involved, on real devices), `partial`
(some behaviour exists in the server core), `planned`, or `non-goal` (with the reason). A row is only `done` when its
REQUIREMENTS section is fully met.

| Area | What people do | CrewCraft | Milestone | Status |
|---|---|---|---|---|
| Chat | One-to-one and group chats, formatting, emoji, reactions, replies, edit and delete, pin | 2.1, 2.2 | M1, M3 | partial (emoji in messages, picked by name, and any of them as a reaction; GIFs and other moving pictures play where they stand; no pictures to pick from an outside service, but stickers the people of the server make from pictures they have) |
| Chat | Mentions of people, teams, channels and groups | 2.1, 2.12 | M1, M4 | partial (people, named groups that the operator or an administrator makes, and everyone in a room, offered while one types; a team or a channel has no name of its own to mention yet: `@everyone` in its General channel reaches a team) |
| Chat | Priority and urgent messages, scheduled send, read receipts | 2.1, 2.3 | M3 | partial (important and urgent messages, urgent ones told again until read while the app runs; read receipts in rooms of up to 20 people, with one switch for showing and seeing them; messages the server sends at a time their writer chooses, once or again and again) |
| Chat | Forward, share to another chat, save for later | 2.1 | M3 | partial (forwarding with files, pinned messages and a Saved list; no words of one's own with a forward, and no share from another app yet) |
| Chat | What is behind a link: a page's title and text under the message | 2.1 | M3 | partial (from sites the operator lists; no picture, and whoever wrote the message cannot take it off) |
| Chat | A chat in its own window, which can stay on top | 2.20 | M3 | done on computers (threads, changing and forwarding a message are in the main window) |
| Teams | Teams with owners and members, standard, private and shared channels, General channel | 2.2 | M1, M3 | partial (all of it is in the server, the app and the command line, proven by tests; not used on real devices yet) |
| Teams | Posts with threaded replies, announcements, channel moderation | 2.2, 2.11 | M3 | partial (a channel shows posts with their latest replies, titles and announcements, and rooms where only admins and the members they allow start posts or write) |
| Teams | Team templates, archive and restore a team | 2.2 | M4 | done (a new team starts with the channels of one you are in) |
| Teams | Channel and chat tabs (files, documents, plugins) | 2.2, 2.20, 2.18 | M3, M11 | partial (web pages, documents of the library and shared notes; no tab made by a plugin yet) |
| Teams | Shared channels with another organization | n/a | later | planned (federation, after 1.0) |
| Activity | Activity feed with mentions, replies, reactions, missed calls | 2.7 | M3 | partial |
| Activity | Notification settings per room; quiet hours | 2.7 | M3 | partial (all messages, mentions only or nothing per room; quiet hours and a pause, per computer) |
| Search | Messages, people, files; filters; jump to message | 2.6 | M1, M3 | partial |
| Keyboard | Shortcuts, a list of them, a box that goes to a room or a command | 2.2, 2.20 | M3 | done on computers |
| Presence | Who is writing a message | 2.3 | M3 | done (in the open room; not for a thread's reply box) |
| Presence | Automatic and chosen presence, status message, out of office | 2.3, 2.16 | M1, M9 | partial (automatic, chosen and in-a-call presence, a status message with an end, do not disturb, out of office with dates and a message, working hours; no "in a meeting") |
| Calls | Audio and video calls in any chat, screen sharing, device choice | 2.5 | M7 | partial (start, join and ring in any room, end-to-end encrypted media through CrewCraft's media server; sound and mute on computers and phones; device choice on computers; cameras on computers and phones; screen sharing on computers; the operator sees why calls had no sound) |
| Calls | Leave a voice message when nobody answers | 2.5 | M7 | built |
| Calls | Call history, missed calls, call from the directory | 2.5, 2.17 | M7, M9 | built |
| Meetings | Scheduled and instant meetings with chat, lobby, raise hand, reactions | 2.5 | M7 | partial (scheduled meetings from the calendar, join and start now, guest lobby with admit, decline and remove, raise hand, reactions, mute everybody else and the spotlight, a call on hold while the person is in another, ringing somebody else into a call and handing it over, moving a call to another device, who came and for how long, notes that everybody writes; who may speak, show a camera and share a screen, chosen before a meeting begins and in the call) |
| Meetings | Grid and focus layouts, a window of its own for the call | 2.5, 2.20 | M7 | built |
| Meetings | Background blur | 2.5, 2.20 | M7 | planned |
| Meetings | Recording and transcription with consent, live captions | 2.5 | M12 | planned (local processing only) |
| Meetings | Breakout rooms, polls, meeting notes | 2.5, 2.15 | M12 | partial (polls in every room, and so in a meeting's; one text of notes for each meeting; small groups that a call is split into, for a time or until they are brought back) |
| Meetings | Webinars and town halls (large audiences, presenters, Q and A) | 2.5 | M12 | planned |
| Meetings | Guests join from a browser without an account | 2.5, 2.13 | M7 | planned |
| Guests | Guests added to teams and chats by invitation, clearly labelled, limited | 2.13 | M7 | planned |
| Files | Voice and video clips as messages | 2.4 | M7 | partial (voice messages, recorded, heard and sent in the app and on the command line; no video) |
| Files | Channel and chat files, personal files, folders, versions, recycle bin | 2.4, 2.14 | M8 | partial (a library in every room and a search over all of them, in the app and on the command line, links to a document for people who are not in the room, and all libraries in the computer's file manager) |
| Files | Share links with permissions and expiry, file requests | 2.14 | M8 | planned |
| Files | Open files from the OS file manager, sync folder | 2.14 | M8 | partial (every library in the file manager while the app runs; no folder that stays in sync without it) |
| Documents | Edit documents together in the app, comments, history | 2.15 | M10 | planned |
| Documents | Whiteboard | 2.15 | M12 | planned |
| Documents | Spreadsheets | 2.15 | M12 | planned |
| Documents | Live cards that stay in sync inside chat messages | 2.15 | M12 | planned |
| Documents | Office file formats (.docx, .xlsx) | 2.15 | M12 | planned (import and export) |
| Calendar | Personal and team calendars, day, week and month views, time zones | 2.16 | M9 | partial (work-week agenda in 2.5) |
| Calendar | Invitations with RSVP, recurring meetings, scheduling assistant, room booking | 2.16 | M9 | partial (answers from everybody in the room, who can propose another time; times offered at which everybody is free; recurring meetings, of which one or all that follow can be changed, also how often and until when; places to meet that are booked for one meeting or all that follow) |
| Calendar | Calendar apps on the device (CalDAV), .ics import, export and subscriptions | 2.16 | M9 | partial (a meeting saved as an .ics file) |
| Contacts | Organization directory, profile cards, org chart | 2.17 | M9 | partial (search, cards with chat, call and video call, the people above and below, pictures; nothing to email or schedule from a card) |
| Contacts | Personal and team contacts, CardDAV, vCard and CSV | 2.17 | M9 | planned |
| Admin | Users, groups, roles, bulk import and export, deactivation | 2.12 | M4 | partial (administrators add and invite people, remove devices, let somebody start over, take out who left, change roles in rooms, and make groups of people and change them in the app; the rest with commands on the server) |
| Admin | Policies for messaging, meetings, files, guests and retention | 2.12 | M4 | partial (who may change and delete what they sent, make rooms, send files and urgent messages, start calls and invite guests, by groups of people, and why somebody may; how long messages are kept, for the server and for a room; by an administrator in the app or with a command on the server) |
| Admin | Audit log, retention, export, signed-in devices | 2.11 | M1, M4 | partial (a command on the server exports what somebody wrote or a whole room, with the meetings and calls, removes messages after a period and holds what a legal case needs; another one takes the words of removed and deleted messages off the disk; in the app an administrator sets the period and everybody in a room reads it, and holds and exports stay on the server) |
| Admin | Directory provisioning (SCIM), single sign-on (OpenID Connect) | 2.12, 7 | M4 | partial (sign-in and enrollment through an OpenID Connect provider, with an invitation or with one link for everybody at the organization's domains; no SCIM) |
| Apps | Bots, slash commands, message actions, tabs, webhooks | 2.18 | M11 | partial (service accounts post, with files too, answer and follow the rooms they may read, from the command line; people write to one directly where the operator allows it; it suggests messages that a person sends; the operator can let one read every room; a room can let one only suggest; a webhook posts what a program sends in a room; a room has an email address for named senders) |
| Apps | Approve, install and manage apps per organization and team | 2.18 | M11 | planned |
| Look | Themes (light, dark, high contrast), density, organization accent and logo | 2.19 | M3, M11 | partial (theme files with contrast checks, organization theme, name and logo from the server, set by an administrator in the app, each person's choice of colors and text size in the app) |
| Clients | Desktop (Windows, macOS, Linux), web, Android, iOS with notifications | 2.9, 2.10 | M3 to M6 | partial (the desktop app on all three systems; early Android and iOS builds; no web client) |
| Phone system | Calling ordinary phone numbers, dial-in | n/a | n/a | non-goal (needs a telephone carrier) |
| AI assistant | Built-in AI summaries and drafting | 2.18 | n/a | non-goal in the core; a plugin may add one |
| Workforce apps | Shifts, walkie-talkie, approvals, tasks boards | 2.18 | n/a | non-goal in the core; plugins |
| Office suite | Deep integration with one vendor's office cloud | n/a | n/a | non-goal; open standards (WebDAV, CalDAV, CardDAV, iCalendar, vCard) instead |
