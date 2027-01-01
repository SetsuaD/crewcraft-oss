# Files and attachments (design, task T330)

REQUIREMENTS.md section 2.4 says what files must do. This is the plan for building it on what exists: the
mutual-TLS device connection (every byte of a file travels inside a signed-in session, so the device rule of
SECURITY-DESIGN.md applies unchanged), the room journal, and the chunk reassembly of `server-core::upload` (T107).
Each part below lands as its own test-defined task.

## Storage (T330a)

- Bytes live in the server's data directory under `files/`, named by the lowercase hex SHA-256 of their content
  (`files/ab/abcd...`, two-character fan-out). Identical content is stored once.
- An upload in progress is a file under `files/partial/`, named by a random id, owner-only like the rest of the data
  directory. It is never served.
- Finishing an upload: hash the partial file, check the hash the client declared, `fsync` it, then rename it to its
  content name (or delete it when that name already exists: same bytes). Only after the rename is the file record
  written to the journal. A crash before the record leaves bytes nothing refers to; they are removed at start-up,
  unless any record refers to their hash (when in doubt, the bytes are kept).
- A file record (`Op::FileStored`, in the room journal so membership and redaction rules apply to it in order):
  room, uploader, file id (a random 128-bit id, so two uploads of the same bytes are two files), content hash, size,
  name (1 to 255 bytes, no path separators or control characters), and the image's width and height when the bytes
  start with a PNG, JPEG, GIF or WebP header. No type is trusted from the client.
- Limits: one file up to 100 MB (configurable); at most 64 uploads in progress per server and 4 per person. A
  per-person quota comes with the administration work (REQUIREMENTS 2.11).

## Upload over the device connection (T330b)

New requests, behind a handshake feature bit (`FEATURE_FILES`), each answered like the others:

1. `UploadBegin { room, name, size, sha256 }`: refused before any byte is sent when the person is not a member, the
   room is read-only, `size` is 0 or over the limit, or the limits of uploads in progress are reached. `Ok` carries
   the upload id.
2. `UploadChunk { upload, offset, bytes }`: 1 byte to 256 KiB, in order or not, each chunk checked against the
   declared size (the T107 rules: a repeated chunk with other bytes is a conflict). Chunks are written to the partial
   file as they arrive, never held whole in memory.
3. `UploadFinish { upload }`: the hash and size are checked, membership and room state are checked **again**, and only
   then is the record written. `Ok` carries the file id.

An upload not finished within 10 minutes of its last chunk, or whose connection closes, is discarded.

## Attaching (T330c)

`Post` gains an optional list of up to 10 file ids. Each must be the poster's own upload in that room and not yet
attached to anything; otherwise the post is refused (`E_BAD_ATTACHMENT`) and nothing is posted. The message's event
carries the attachments (file id, name, size, image size), and so does its push, so clients draw them with the
message. A body may be empty only when files are attached. Redacting a message detaches its files: they are then not
found.

A service account attaches files with a request of its own, `ServicePostFiles` (T635), made once for its key as every post of
a service is. It names each file by its name and its SHA-256: the server looks for the service's own upload in that room that
no message has, and answers `E_NO_SUCH_FILE` when there is none. The service asks first and uploads only then, so one that
asks again after a lost answer, or that may not post there, uploads nothing.

A file that no message carries for 7 days is removed, its record and its bytes, and no longer counts against the
person's storage (T530, `server-core::unposted`). It is left when somebody gives up a message after the upload, or loses
the connection in between. A file of a message that waits to be sent (T487) is one that a message carries. The time starts
again when the server restarts.

## Download (T330d)

`Download { file, offset, length }` (up to 256 KiB per request) answers with the bytes. Membership in the file's
room is checked on every request, and a file on a redacted message, or in a room the person has left, is not found.
The client writes what it downloads to a file the person chose, or, for an inline image preview, keeps it in memory
up to a size cap. A preview that moves plays for 30 seconds, one frame decoded at a time; a picture of more than a million
pixels a frame, and what goes beyond 64 MB of such files, shows its first frame only (T640).

**View** (T644), and a click on a picture under its message, shows the picture as large as the window: up to 32 MiB, also one
that is too large for a preview (8 MiB). The app fetches it again for that, as it keeps only the small one, and keeps at most
4096 pixels a side of it in memory until it is closed. Zoom in and Zoom out, the wheel with Ctrl or two fingers bring it
closer; the arrow keys, the wheel, the mouse or a finger move it. Previous and Next go round the pictures of the room's loaded
messages, or of the files that the Files area lists. What is no picture after all says so and can still be saved.

CrewCraft opens nothing a server sends by itself; the person can, once it is saved (T514):

- **Open and Show in folder** follow a save on a computer, and stay in the Ctrl+K box. Open hands the file to the program
  the system has for it. It is offered only for documents, pictures, sound and video that hold no program: not for
  programs, scripts, shortcuts, web pages, SVG, archives, or office files that can hold macros. The list is `OPENS` in
  `apps/crewcraft/src/saved_file.rs`.
- **Every saved file is marked as received from somebody else**, as browsers do, so Windows and Office open it protected
  and macOS checks a program before its first start. Linux has no such mark. A file that cannot be marked is not offered.

## The app (T330e)

An attach button and dropping a file onto the composer (desktop), the file chips on a message (name, size; an
image's preview), and Save. A file that takes longer than a second shows above the conversation how much of it is through,
with Cancel (T528). A cancelled upload is taken off the server, a cancelled save off the disk. A message waits for the files
being added to it.
The command-line chat sends a file with `send`, names the files of each message in `sync`, and saves them with `save` (T529).

**Files go a part at a time (T527).** Between the parts the app does everything else: it sends and fetches messages, and
keeps the call going. A part is 16 to 256 KiB, larger while parts pass quickly and smaller while they pass slowly, so a
message usually waits about a second at most on a slow connection. Uploads, saves and previews take turns; files of one kind go in
the order they were asked for. A transfer whose connection is lost goes on where it was once the session is back; signing
out gives it up, and removes the part of a file already saved.

**Photos and videos go without the camera's notes (T432).** A phone writes the place, the time and its own model into
every photo. The app leaves that out as it reads the file for the upload, so neither the room nor the server ever has it;
the file on the sender's device is not changed. The picture is not encoded again and keeps its colour profile and how it
is turned.

- JPEG, PNG, WebP, HEIC/HEIF/AVIF, MP4 and MOV. The second picture or the video that some phones put behind a photo goes
  too. What other programs keep in a picture stays, such as a drawing in a PNG or a heat camera's measurements.
- Sent as they are: raw photos, TIFF, documents, archives, and the position a sports camera records along with a film as
  a track of its own. To send a photo with its notes on purpose, put it in a ZIP file.
- `crates/client-core/src/camera_notes.rs` lists what goes, format by format.

One part (256 KiB) may take 30 seconds each way, so files get through a connection of about 70 kbit/s (T525).

## Tabs (T645)

A tab is a name over a room that leads to a web page, to a document of the room's library, or to notes. Who may write in the
room adds, renames, moves and removes tabs, at most 20; everybody in the room, guests too, sees and opens them.

- `crates/server-core/src/tabs.rs`; journal: `Op::Tab` (93), one record for each change. Adding, renaming and removing one
  puts a line in the room; another order and saved notes do not. What changes nothing is not recorded.
- A tab for a document names its entry in the library, so it shows the newest version. When the document is deleted the tab
  says so, and works again when it is restored. An address is `http` or `https`; nothing is fetched from it.
- Notes work as those of a meeting do (MEETINGS.md): a save names the version it was made from and is refused with
  `E_CONFLICT` when somebody else was faster, and the client puts the two together. Removing the tab deletes its notes, so the
  app asks first. Notes are not messages: search does not find them, and no retention period takes them.
- Wire: request 134 and frame 201 (`crates/proto/src/tabs.rs`), announced by `more::TABS`; notes come as frame 187. The app
  asks for the tabs of the open room when it opens, when a line arrives and every few polls.
- In the app (`room_tabs.rs` in `crates/desktop-ui`) the row is under the room's name, on a phone among its options. A picture
  opens as large as the window, another document in the library, a web page in the browser, notes in place of the
  conversation. A conversation in a window of its own has no tabs. Command line: `tabs`, and `tab` with `page`, `document`,
  `notes`, `rename`, `move`, `remove`, `read`, `line` and `write`.

## Stickers (T641)

A sticker is a picture with a name that everybody with an account can put in a message. It is made from a PNG, JPEG, GIF or
WebP picture of at most 2 MiB in a message or library that the person can read, and is a file of its own from then on: it has
its own number, so that reading it gives no way to the message or room it came from, and it stays when that message goes.
A server has at most 500, and one person adds at most 100. Two cannot have the same name, or the same bytes.

- `crates/server-core/src/stickers.rs`; journal: `Op::Sticker` (92). The bytes are in the file store with all others and count
  for nobody's storage. A sticker is read with `Download` and put in a message with `library::Ask::Take`, whose copy counts
  for who sends it. Who made it, and a moderator, can remove it: the copies in messages stay.
- Wire: `crates/proto/src/stickers.rs`, announced by `more::STICKERS`. Command line: `stickers`, and `sticker` with `add`,
  `send` and `remove`.
- In the app (`stickers.rs` in `crates/desktop-ui`) they are behind the Stickers button by the message box, and "Make a
  sticker of" is under a chosen message with a picture. Only the pictures on the screen are read, and one moves only while
  the pointer or the keyboard is on it.

## Libraries (T541)

Every room has a library (REQUIREMENTS 2.14): folders, and documents with their versions. The library of a direct message
is of the two in it, a channel's is of the team, and that of the room with a person's own notes is their own files. Whoever
is in the room reads it. Whoever may start a post there changes it: so nobody in an archived room, and only admins and those
let post where only admins may.

- **Entries.** A folder or a document has a number of its own in the room, never used again. Names are unique in a folder,
  whatever the case. Folders go 10 deep, and a room has at most 10,000 entries, those in the bin among them.
- **Versions.** A version is a file record like one on a message, so download, quotas and storage by content work as above:
  it counts for the storage of whoever put it there. It is made from the person's own upload to the room, or as a copy of any
  file they can read: one on a message, in another library, or an earlier version, which is how one is brought back. Who
  saves says which version they had; if somebody saved another one meanwhile, the save is refused (`E_CONFLICT`), so nobody
  writes over what they have not seen. The newest 50 are kept.
- **Bin.** What is deleted goes to the bin with all that is in it. It can be restored for 30 days: to where it was, or to the
  top when that folder is gone, with a number after its name when the name is taken. After that its record goes and then its
  bytes, unless another file has the same.
- **Journal.** Each change is one record (`Op::Library`), as it is on the wire, and an entry that leaves the bin for good is
  one more (`Op::LibraryDrop`). A server from before T541 does not start on a journal that has them.
- Wire: `crates/proto/src/library.rs`. Command line: `library`, with `list`, `new`, `put`, `get`, `versions`, `again`,
  `rename`, `move`, `copy`, `delete`, `bin` and `restore`.
- **In the app (T542).** The Library button in a room's header opens it in the conversation's place (`library_page.rs` in
  `crates/desktop-ui`). The app asks for what is shown again every few polls, about ten seconds, and after every change of
  its own, so what others do shows up by itself, for the first 100 entries of a folder; the rest is read when the person
  asks for more. A file goes through the same queue as one for a message (`transfers.rs`) and is put into the library once
  all of it is on the server. If the folder has a document of that name by then, the person is asked whether it is its next
  version.
- **Between messages and libraries (T543).** A file of a message goes into a library as any copy does: `Change::NewDocument`
  with the message's file. The other way, `Ask::Take` makes a copy of a file the person can read, under a name they give, as an
  upload of theirs to a room, which `PostFiles` then takes; one that no message takes is dropped like any upload. The bytes
  are stored once, and each copy counts for who made it. In the app the form that forwards a message (`forward.rs`) asks
  for the room; on the command line these are `library keep` and `library send`.
- **Search (T546).** The Files area lists the files of messages or, with "In libraries", the documents of the libraries of
  all rooms somebody is in: the one changed last first, 50 at a time, with the same words, kinds and one room. The words are
  looked for in a document's name, the folders it is in, its room's name and who made its last version; what is in a
  document is not read. "Show in library" opens its folder. Command line: `library find`.
- **Links (T544).** Whoever may change a library can make a link to one of its documents, for people with an account on the
  server who are not in the room: `crewcraft://share?server=…&share=…` (`crates/enroll/src/share_link.rs`). It opens the
  newest version, or lets them save new versions too, and works for 1 to 90 days. It never gives more than who made it has:
  it stops while they are not in the room or have no account, and saves nothing while they may not change the library. It
  also stops while its document is in the bin, and when somebody who may change the library ends it. What stopped is
  answered like what never was. Who opened a link, and when, is kept and shown with it to everybody in the room; making,
  opening, saving by and ending one is in the audit log, without the link itself. A document has at most 10 links that work
  at a time, and 250 people can open one. A version saved by a link counts for the storage of who saved it. Wire:
  `crates/proto/src/library_shares.rs`; journal: `Op::LibraryShare`. Command line: `share`, with `make`, `links`, `end`, `open`,
  `get` and `save`. In the app (T547) a document's options have "Links", which makes, copies and ends them; a link that is
  pressed in a message, or opened from another program, opens a page with the document, "Save a copy" and, if the link
  allows it, "Save a new version" (`library_page/links.rs`). Nobody without an account can open one: that takes the guest entrance.
- **In the file manager (T549, T550).** "Open in file manager" in a library opens the folder that is shown there, and with it
  come the libraries of all rooms somebody is in, but archived ones, as folders of their computer, for Explorer, Finder, a
  Linux file manager and any program. They are there until "Take them out", signing out or the end of the app. Phones do not
  have it. `library open` does the same on the command line until Enter is pressed, and prints the address. They speak
  WebDAV to the app itself, on 127.0.0.1 only (`crates/dav`), and it does each step over its own signed-in connection
  (`library_tree.rs` in `apps/crewcraft`); the server has no WebDAV entrance.
  - A room's folder has the name the app shows, a channel's with its team's before it, and the notes room's is "Your files".
    Rooms are made, renamed and removed in the app only.
  - Saving over a document makes its next version. It is refused when somebody saved another one since a program of this
    computer read it last: open it again, or save under another name. Deleting goes to the bin.
  - Within a room, moving keeps a document's versions. To another room its newest version goes and the rest stays in the bin of the
    room it left. A folder of more than 100 things is not copied, or moved to another room, as one.
  - What programs and systems make for themselves (`.DS_Store`, `~$Plan.docx`, `*.tmp`) and empty files stay on the computer.
  - Windows refuses files over 47 MB on WebDAV folders until its registry setting `FileSizeLimitInBytes` allows more. It
    needs its WebClient service (on Windows Server the "WebDAV Redirector" feature), which the app has Windows start.
  - How each system is asked is in `file_manager.rs` in `apps/crewcraft`: a connection and Explorer on Windows, a mount in the
    person's temporary folder and the Finder on macOS, `gio` on Linux, and on KDE the program for `webdav` addresses.

## Later

Sharing one by link with people without an account, a folder that stays in sync, storage per team and search in what documents say
(REQUIREMENTS 2.14).
