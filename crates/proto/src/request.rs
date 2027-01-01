//! Client requests and the server's replies: the payload of a frame (`frame`, T100). Task T124.
//!
//! Wire format, integers big-endian; `str` is a `u16` byte length then that many bytes of UTF-8 (as in `message`).
//!
//! A request is `u8 tag | u32 id | fields`:
//! - tag 1 `Post`: `str room | str text`
//! - tag 2 `Edit`: `str room | u64 target | str text`
//! - tag 3 `Delete`: `str room | u64 target`
//! - tag 4 `Sync`: `str room | u64 cursor`
//! - tag 5 `MarkRead`: `str room | u64 cursor`
//! - tag 6 `Ping`: no fields
//! - tag 8 `ListRooms`: no fields (task T233; tag 7 is unassigned)
//! - tag 9 `Search`: `str query` (1 to `MAX_QUERY` bytes; task T320b)
//! - tag 10 `UploadBegin`: `str room | str name (1 to MAX_FILE_NAME) | u64 size | 32 SHA-256` (task T330b)
//! - tag 11 `UploadChunk`: `16 upload id | u64 offset | u32 length | bytes (1 to MAX_CHUNK)`
//! - tag 12 `UploadFinish`: `16 upload id`
//! - tag 16 `Reply` (task T340a): `str room | u64 parent | str text (0 to MAX_BODY)`, answered as `Post`; announced by
//!   `FEATURE_THREADS`
//! - tag 15 `PostFiles` (task T330c): `str room | str text (0 to MAX_BODY) | u8 count (1 to 10) | count × 16 file id`
//! - tag 14 `Download`: `16 file id | u64 offset | u32 length (1 to MAX_CHUNK)` (task T330d; tag 13 is unassigned)
//! - tags 18 to 21 (task T360a1, docs/CALLS.md), announced by `FEATURE_CALLS`, each answered `Ok { cursor }` with the
//!   call's id: 18 `CallStart`: `str room | u8 video (0 or 1)` (joins the room's open call if it has one); 19
//!   `CallJoin`, 20 `CallHeartbeat` and 21 `CallLeave`: `str room | u64 call`
//! - tags 22 and 23, call keys (task T360d2), answered `Ok { cursor }` with the call's id: 22 `CallKey`: `str room | u64
//!   call | 32 X25519 public key`, the sender's device's key for the call; 23 `CallSeal`: `str room | u64 call | str to
//!   | u64 kid | u16 length | 1 to MAX_SEALED bytes`, a sender key sealed to one participant (`crewcraft_sframe::seal`)
//! - tag 24 `ListFiles` (task T331a): no fields; announced by `FEATURE_FILE_LIST`. Answered `Ok { cursor: n }`, then
//!   by one files frame (`encode_files`): `u8 tag (135) | u32 id | u16 n | n × (16 file id | str room | u64 message
//!   cursor | str uploader (0 to MAX_AUTHOR) | str name (1 to MAX_FILE_NAME) | u64 size | u8 has image size | [u32
//!   width | u32 height])`, n at most `MAX_LISTED_FILES`
//! - tag 25 `StorageUse` (task T332a): no fields; behind `FEATURE_FILES`. Answered `Ok { cursor }` with the bytes the
//!   person's files take, then by an id frame whose 16 bytes are that number and the person's quota, each a big-endian
//!   u64 (`storage_of`)
//! - tag 17 `React` (task T341a): `str room | u64 target | reaction (see `reaction`) | u8 on (0 or 1)`,
//!   answered `Ok { cursor }` of the reaction's event; announced by `FEATURE_REACTIONS`
//! - tags 26 to 28 (task T343), announced by `FEATURE_PINS_SAVED`: 26 `Pin` and 27 `SaveMessage` each carry
//!   `str room | u64 target | u8 on (0 or 1)`. Pin replaces the room's pin, or clears only the matching target, and
//!   answers with its room event cursor. SaveMessage changes a personal reference and answers `Ok { cursor: 0 }`.
//!   28 `ListSaved` carries `str after_room (0 to MAX_NAME) | u64 after_cursor`; empty room and zero start the list.
//!   Its `Ok` counts one saved page, followed by `u8 tag (136) | u32 id | u8 more | u8 n | n × (str room | u64 cursor |
//!   str author | str html | u8 edited)`. Rows contain current full HTML and are strictly ordered by room and cursor;
//!   at most `MAX_SAVED_PAGE` rows fit a frame. Continue after the last row while `more` is true. Booleans are 0 or 1.
//! - tag 29 `MarkUnread` (task T344), announced by `FEATURE_READ_STATE`: `str room | u64 target`. Zero chooses the
//!   newest live message by someone else. `Ok.cursor` is the resulting personal read position, not the room head.
//! - tag 30 `Current` (T345), announced by `FEATURE_GAP_REPLAY`: `str room`. `Ok.cursor` is the captured event head,
//!   followed by bounded `current::CurrentPage` frames until their explicit last flag. See `current` for the codec.
//! - tag 43 `Continue` (task T352), announced by `FEATURE_CONTINUE`: `str archive`, an archive room the signed-in
//!   person can read. Answered `Ok { cursor: 0 }`, then by one continued frame (`encode_continued`): `u8 tag (142) |
//!   u32 id | str room`, the room the conversation continues in (docs/REQUIREMENTS.md "Continuing a conversation").
//!   Asking again answers the same room.
//! - tags 55 `FindPeople` and 56 `CreateRoom` (task T317), announced by `FEATURE_CREATE_ROOMS`: find people with an
//!   account here, and make a group room with some of them. See `new_room` for their fields and the frames that follow.
//! - tag 66 `Quote` (task T342a), announced by `FEATURE_QUOTES`: `str room | u64 quoted | str text (0 to MAX_BODY) |
//!   u8 n (0 to MAX_POST_FILES) | n × 16 file`, answered as `Post`: a message that quotes the live message at `quoted` in
//!   the same room, with files as `PostFiles` has them.
//! - tag 70 `Forward` (task T440), announced by `FEATURE_FORWARD`: `str from | u64 cursor | str to`, answered as `Post`
//!   in the room `to`: the server copies the live message at `cursor` in `from` there, with its files.
//! - tag 71 `Marked` (task T441), announced by `FEATURE_IMPORTANCE`: `u8 importance | a whole Post, PostFiles, Quote or Reply
//!   request with the same id`, answered as that request: the message it posts is important (1) or urgent (2).
//! - tag 72 `MoreFeatures` (task T443), announced by `FEATURE_MORE`: `u64 features`, the second set of features the
//!   client knows; `Ok.cursor` is those the server knows too. See `more`.
//! - tags 73 `SetSections` and 74 `ListSections` (task T447), announced by `more::SECTIONS`: a person's own sections of
//!   their room list. See `sections` for their fields and the sections frame (156).
//! - tags 75 `ListDevices` and 76 `EndDevice` (task T469), announced by `more::DEVICES`: the person's own devices. See
//!   `devices` for their fields and the devices frame (157).
//! - tag 77 `ListVersions` (task T479), announced by `more::VERSIONS`: the earlier versions of an edited message. See
//!   `versions` for its fields and the versions frame (158).
//! - tag 78 `ListCalls` (task T480), announced by `more::CALL_HISTORY`: the calls the person had or missed. See
//!   `call_history` for its fields and the calls frame (159).
//! - tags 79 `Here` and 80 `SetStatus` (task T481), announced by `more::PRESENCE`: who is there, and what a person shows.
//!   See `presence` for their fields and the presence frame (160).
//! - tag 81 `Writing` (task T483), announced by `more::WRITING`: who is writing a message in a room. See `writing` for its
//!   fields and the frame that answers (161).
//! - tag 82 `Receipts` (task T485), announced by `more::RECEIPTS`: who has read how far in a room, and whether the person
//!   shows it. See `receipts` for its fields and the frame that answers (162).
//! - tag 83 `Report` and tag 84 `Reports` (task T486), announced by `more::REPORTS`: a person reports a message to the
//!   moderators, and a moderator reads what was reported and closes it. See `reports` for the fields and the frame (163).
//! - tag 85 `Later` and tag 86 `Waiting` (task T487), announced by `more::LATER`: a message the server sends later, and
//!   the person's messages that wait for that. See `later` for the fields and the frame (164).
//! - tags 87 `PostPoll`, 88 `Polls`, 89 `Vote` and 90 `ClosePoll` (task T488), announced by `more::POLLS`: polls in a room.
//!   See `polls` for the fields and the frame (165).
//! - tag 91 `Find` (task T492), announced by `more::FIND`: a search page after page. See `find` for its fields and the found
//!   frame (166).
//! - tag 93 `ServiceRoom` (task T494): a service account's room for a record in another system. See `linked_room` for its
//!   fields and the linked room frame (168).
//! - tag 110 `ServiceRooms` (task T551): the rooms a service account is in. See `service_rooms` for its field and the rooms
//!   page (183).
//! - tag 111 `ServiceDirect` (task T552): a service account's message to one person, in their direct message. See
//!   `service_post`.
//! - tags 112 `ServiceSuggest`, 113 `ServiceSuggestions` and 114 `Suggestions` (task T553): messages a service account
//!   suggests to a person. See `suggestions`.
//! - tag 94 `LookInto` (task T495), announced by `more::LOOK_INTO`: a moderator lists the server's rooms or reads one. See
//!   `look_into` for its fields and its frame (169).
//! - tag 95 `Feedback` (task T506), announced by `more::FEEDBACK`: what a person says about the app. See `feedback` for its
//!   fields and the frame that follows its answer (170).
//! - tag 96 `CallAct` (task T510), announced by `more::CALL_ACTS`: a raised hand, a reaction and more in a call. See
//!   `call_acts` for its fields and the frame that follows its answer (172).
//! - tag 97 `SetAbsence` (task T513), announced by `more::ABSENCE`: when the person is out of office. See `presence`.
//! - tag 98 `ListGroups` (task T520), announced by `more::GROUPS`: the groups of people a message can mention. See
//!   `people_groups` for its field and the frame that follows its answer (173).
//! - tags 99 `CREATE_TEAM`, 100 `ADD_CHANNEL`, 101 `RENAME_TEAM` (task T533) and 102 `ADD_PRIVATE_CHANNEL` (T536),
//!   announced by `more::TEAMS`: `Team`. See `teams` for their fields and the frame that then follows every room list
//!   (175). 103 `SHARE_CHANNEL` (T539), announced by `more::SHARED`, is another `Team`, and so is 115 `CREATE_TEAM_LIKE`
//!   (T556), announced by `more::LIKE_TEAMS`.
//! - tag 116 `Attendance` (task T557), announced by `more::ATTENDANCE`: who came to a meeting. See `attendance` for its
//!   field and the frame (186).
//! - tag 117 `MeetingNotes` (task T558), announced by `more::MEETING_NOTES`: read or save the notes of a meeting. See
//!   `meeting_notes` for its fields and the frame (187).
//! - tag 118 `WorkHours` (task T559), announced by `more::WORK_HOURS`: read when people work, or give the person's own hours.
//!   See `work_hours` for its fields and the frame (188).
//! - tag 119 `Directory` (task T560), announced by `more::DIRECTORY`: find people by their details, read a person's card, or give
//!   the person's own details. See `directory` for its fields and the frame (189).
//! - tag 120 `Picture` (task T561), announced by `more::PICTURES`: list who has a profile picture, read one, or give the
//!   person's own. See `pictures` for its fields and the frame (190).
//! - tag 121 `Repeat` (task T563), announced by `more::REPEATS`: a message the server sends at each of several times. See
//!   `later` for its fields, and for the frame (191) that then answers `Waiting`.
//! - tag 122 `MeetingRoles` (task T566), announced by `more::MEETING_ROLES`: who will do what in a meeting. See `call_roles`
//!   for its fields and the frame (193).
//! - tag 123 `MeetingSeries` (task T569), announced by `more::MEETING_SERIES`: meetings that repeat. See `series` for its
//!   fields and the frame (194).
//! - tag 124 `MeetingAnswers` (task T570), announced by `more::MEETING_ANSWERS`: whether people come to a meeting. See
//!   `answers` for its fields and the frame (195).
//! - tag 125 `FreeTimes` (task T571), announced by `more::FREE_TIMES`: when the people of a room are taken. See `free_times`
//!   for its fields and the frame (196).
//! - tag 126 `Administer` (task T572), announced by `more::ADMINISTRATION`: an administrator looks after the server's people.
//!   See `administration` for its fields and the frame (197).
//! - tag 127 `LinkPreviews` (task T579), announced by `more::LINK_PREVIEWS`: what is behind the links in messages. See
//!   `link_previews` for its field and the frame (198).
//! - tag 128 `CallReport` (task T580), announced by `more::CALL_REPORTS`: how the sound of a call was for the person. See
//!   `call_report` for its fields. A response starts with 128 too; the two go opposite ways and never meet.
//! - tag 129 `AppPackage` (task T598), announced by `more::APP_PACKAGES`: a part of the app's newer version, which the server
//!   holds. See `app_update` for its fields; answered as `Download` is.
//! - tag 130 `DeviceCode` (task T630), announced by `more::DEVICE_CODES`: an invitation for another device of the person's
//!   own. See `devices` for its field and its answer.
//! - tag 131 `GuestLinkPlace` (task T370r), announced by `more::GUEST_LINKS`: `u64 meeting`, whose guest link is open. Where that
//!   link leads; see `guest` for the answer. A response starts with 131 too; the two go opposite ways and never meet.
//! - tag 136 `ServerLook` (task T653), announced by `more::SERVER_LOOK`: the organization's name, theme and colors. See
//!   `server_look` for its field and the frame (205). A response starts with 136 too; the two go opposite ways and never meet.
//! - tag 137 `MayDo` (task T656), announced by `more::RULES`: no fields. What the person may not do here; see `rules`. A response
//!   starts with 137 too; the two go opposite ways and never meet.
//! - tags 104 `LIST_FOLDER`, 105 `LIST_DOCUMENT` and 106 `CHANGE_LIBRARY` (task T541), announced by `more::LIBRARIES`:
//!   `Library`. See `library` for their fields and the frames that follow the first two (178, 179). 107 `TAKE_FILE` (T543)
//!   is another `Library`, answered by an id frame (133), and so is 108 `FIND_DOCUMENTS` (T546), answered by a found frame
//!   (180). 109 `SHARE_DOCUMENT` (T544) is one more: see `library_shares` for its fields and frames (181, 182).
//! - tag 92 `FindFiles` (task T493), announced by `more::FILE_PAGES`: the files of all rooms page after page. See `file_pages`
//!   for its fields and the page frame (167).
//! - tag 57 `OpenDirect` (task T318), announced by `FEATURE_DIRECT`: find or make the direct message with one person.
//!   See `direct` for its field, its answer and the frame that then follows every room list.
//! - tags 58 `ListMembers` and 59 `ChangeMember` (task T319a), announced by `FEATURE_MEMBERS`: who is in a room, and
//!   adding, removing and changing them. See `members` for their fields and the frame that follows the first.
//! - tag 60 `DescribeRoom` (task T319c), announced by `FEATURE_ROOM_DETAILS`: give a room another name or topic. See
//!   `room_details` for its fields and the frame that then follows every room list.
//! - tags 41 `SetRoomSetting` and 42 `ListRoomSettings` (task T346), announced by `FEATURE_ROOM_SETTINGS`: a person's
//!   own pin, mute and hide settings for a room. See `room_settings` for their fields and the settings frame (141).
//!   Tags 32 to 40 and 63 belong to the enrollment and sign-in openings (`bootstrap`, `signin`) and are never chat
//!   requests.
//! - tag 61 `RoomStamps` (task T354), announced by `FEATURE_ROOM_STAMPS`: no fields. For every room `ListRooms`
//!   lists, whether a `Sync` of it would bring anything new. See `room_stamps` for its answer and the stamps frame
//!   (151).
//! - tag 62 `RenewCertificate` (task T242), announced by `FEATURE_RENEWAL`: a new certificate for this device's key.
//!   See `renewal` for its field and the frame that follows its answer.
//! - tag 69 `AppUpdate` (task T413a), announced by `FEATURE_APP_UPDATE`: what the app is, answered with the newer
//!   version the server has for it, if any. See `app_update` for its fields and the offer frame (155).
//! - tag 64 `ServicePost` (task T620f): a service account's message, made once for its key. No feature bit announces
//!   it: only a service account's connection may send it. See `service_post` for its fields and the posted frame (153).
//! - tag 65 `ServiceNotify` (task T621): the same, in a person's own room. See `service_post`.
//! - tag 132 `ServicePostFiles` (task T635): a service account's message with files it uploaded, made once for its key. See
//!   `service_post`.
//! - tag 133 `Stickers` (task T641), announced by `more::STICKERS`: list the server's stickers, add one, or take one away. See
//!   `stickers` for its fields and its frame (200).
//! - tag 134 `Tabs` (task T645), announced by `more::TABS`: list or change the tabs of a room, or read or save the notes of one.
//!   See `tabs` for its fields and its frame (201).
//! - tag 135 `Venues` (task T648), announced by `more::VENUES`: list or change the places to meet, or book one for meetings. See
//!   `venues` for its fields and its frame (202).
//! - tags 67 `ServiceRead` and 68 `ServiceReply` (task T622a): a service account reads a room it may read, and replies
//!   to one message there, once for its key. See `service_read` for their fields and the read page (154).
//! - tags 48 and 49 (T347), announced by `FEATURE_ACTIVITY`: `ListActivity` carries `u8 filter`; `Ok.cursor` is the
//!   person's activity head, followed by one `activity::ActivitySnapshot`. `MarkActivitySeen` carries `u64 through`;
//!   `Ok.cursor` is the resulting seen position.
//!
//! - tags 44 to 47, meetings (task T370a, docs/MEETINGS.md), announced by `FEATURE_MEETINGS`: 44 `MeetingSave`: `str
//!   room | u64 meeting (0 makes a new one) | u64 version (0 exactly when meeting is 0) | u64 start_ms | u16 duration
//!   minutes | str title (1 to meeting::MAX_TITLE_BYTES) | str agenda (0 to MAX_BODY)`, answered `Ok { cursor }` with
//!   the meeting's id and then a meetings frame (`meeting::encode_meetings`) holding the saved meeting; 45
//!   `MeetingCancel`: `str room | u64 meeting | u64 version`, answered `Ok { cursor }` with the new version; 46
//!   `MeetingList`: `u64 from_ms | u64 to_ms`, answered `Ok { cursor: n }` and a meetings frame of the n meetings in
//!   the person's rooms that overlap the window; 47 `MeetingJoin`: `u64 meeting`, answered as `CallStart` is (the
//!   call's id, and with `FEATURE_MEDIA` the media frame)
//! - tags 50 to 53, guest meetings (T370c), announced by `FEATURE_GUEST_MEETINGS`: 50 `GuestMeetingSave` carries
//!   kind 0 and `str room | u64 start_ms | u16 duration | str title | str agenda | str host_name | u64 expires_ms |
//!   u8 lobby | u8 confirm_direct`, or kind 1 and `u64 meeting | u64 revision | u8 lobby | u8 confirm_direct`.
//!   51 `GuestLinkClose` carries `u64 meeting | u64 revision`; 52 `GuestLobbyList` carries `u64 meeting`;
//!   53 `GuestLobbyDecide` carries `u64 meeting | u64 guest | u64 revision | u8 decision`. A successful request
//!   is followed by a correlated `guest::GuestReply`; only creation returns the code.
//! - tag 54 `Window` (task T353, docs/GAP-REPLAY.md "Older windows"), announced by `FEATURE_OLDER_MESSAGES`: `str room |
//!   u64 after | u64 before | u8 from (0 newest, 1 oldest, 2 around) | [u64 target, only for around]`. It asks for
//!   current messages whose cursors lie strictly between `after` and `before`. `Ok.cursor` is 1 when that range holds
//!   newer messages than the window, else 0, and then come `current::CurrentPage` frames as for `Current`, whose
//!   `older` says whether the range holds older ones.
//!
//! A response is `u8 tag | u32 id | fields`, where `id` repeats the request's:
//! - tag 128 `Ok`: `u64 cursor`
//! - tag 129 `Error`: `u16 code | str detail`
//!
//! `ListRooms` is answered `Ok { cursor: n }`, and then, as `Sync`'s events follow its answer, by one room-list frame
//! (`encode_rooms`): `u8 tag (131) | u32 id | u16 n | n × str room`, where `id` repeats the request's and `n` is 0 to
//! `MAX_ROOMS`.
//!
//! `Search` is answered `Ok { cursor: n }`, and then by one hits frame (`encode_hits`): `u8 tag (132) | u32 id | u16 n |
//! n × (str room | u64 cursor | str author | str snippet)`, where `n` is 0 to `MAX_HITS`, newest first: the messages the
//! signed-in person can read whose words begin with every word of the query. `cursor` is the message's own (the key for
//! opening it), `author` 0 to `MAX_AUTHOR` bytes (empty when the server no longer knows it), `snippet` 0 to
//! `MAX_SNIPPET` bytes of the message's current plain text.
//!
//! `UploadBegin` and `UploadFinish` are answered `Ok { cursor: 0 }`, and then by one id frame (`encode_id`): `u8 tag
//! (133) | u32 id | 16 value`, the new upload's id or the finished file's id. `UploadChunk` is answered `Ok` with the
//! number of bytes the upload has received so far. All three are announced by `FEATURE_FILES` (docs/FILES.md).
//!
//! `Download` is answered `Ok { cursor: n }` and then by one bytes frame (`encode_bytes`): `u8 tag (134) | u32 id |
//! u32 n | n bytes`, the file's bytes from `offset`, at most `length` (fewer at the end of the file, none past it).
//!
//! With `FEATURE_MEDIA` (task T360b2, docs/CALLS.md "Admission"), a successful `CallStart` or `CallJoin` is followed by
//! one media frame (`encode_media`): `u8 tag (137) | u32 id | str media server address (1 to MAX_MEDIA_ADDRESS) | u16 n
//! | n bytes`, the media credential (`crewcraft-media-auth`, 1 to `MAX_CREDENTIAL` bytes) for the signed-in device to
//! join that call on that media server. A server with no media server configured does not announce the bit.
//!
//! Also with `FEATURE_MEDIA`, tag 31 `CallOffer` (task T360b6): `str room | u64 call | u16 n | n bytes credential (1 to
//! MAX_CREDENTIAL) | u32 m | m bytes WebRTC offer (SDP, UTF-8, 1 to MAX_SDP)`, from someone in the call: the server relays
//! it to the media server and answers `Ok { cursor }` with the call's id, followed by one answer frame (`encode_answer`):
//! `u8 tag (140) | u32 id | u32 m | m bytes SDP answer`; or an `Error` when the media server refused or cannot be reached.
//!
//! `room` is 1 to `message::MAX_NAME` bytes, `text` 0 to `message::MAX_BODY` bytes, `detail` 0 to `MAX_DETAIL` bytes.
//!
//! `ListRooms` is an addition to protocol version 1, announced by the handshake feature bit `FEATURE_LIST_ROOMS`. A
//! client sends it only when the server's `Welcome` carries that bit: an older server does not know the tag and
//! would close the connection. `Search` is announced the same way by `FEATURE_SEARCH`.

use crate::activity::ActivityFilter;
use crate::guest::{GuestDecision, GuestMeetingChange, GuestMeetingDraft, MAX_GUEST_NAME_BYTES};
use crate::meeting_notes::NotesAsk;
use crate::message::{CodecError, MAX_BODY, MAX_NAME};
use crate::teams::TeamAsk;

pub const MAX_DETAIL: usize = 256;
/// The most rooms one room-list frame carries.
pub const MAX_ROOMS: usize = 512;
/// The handshake feature bit (`handshake::Hello::features`) for `ListRooms` and its room-list frame.
pub const FEATURE_LIST_ROOMS: u32 = 1;
/// The first byte of a room-list frame.
pub const ROOMS_TAG: u8 = 131;
/// The handshake feature bit for `Search` and its hits frame (task T320b).
pub const FEATURE_SEARCH: u32 = 2;
/// The first byte of a hits frame.
pub const HITS_TAG: u8 = 132;
/// The longest search query, in bytes.
pub const MAX_QUERY: usize = 200;
/// The most hits one hits frame carries.
pub const MAX_HITS: usize = 100;
/// The handshake feature bit for uploads (task T330b).
pub const FEATURE_FILES: u32 = 4;
/// The handshake feature bit for threads: `Reply` and the `Threaded` push (task T340a).
pub const FEATURE_THREADS: u32 = 8;
/// The handshake feature bit for reactions: `React` and the `Reacted` push (task T341a).
pub const FEATURE_REACTIONS: u32 = 16;
/// The handshake feature bit for archive rooms: the `Archived` and `Sent` pushes (task T350d1).
pub const FEATURE_ARCHIVE: u32 = 32;
/// The handshake feature bit for calls: the call requests and the `CallLine` and `CallState` pushes (task T360a1).
pub const FEATURE_CALLS: u32 = 64;
/// The handshake feature bit for the file list: `ListFiles` and its files frame (task T331a).
pub const FEATURE_FILE_LIST: u32 = 128;
/// The handshake feature bit for pin snapshots and personal saved messages (task T343).
pub const FEATURE_PINS_SAVED: u32 = 256;
/// Authoritative personal read positions and the mark-as-unread request (task T344).
pub const FEATURE_READ_STATE: u32 = 1024;
/// Explicit event gaps and bounded, atomic current-message recovery (T345).
pub const FEATURE_GAP_REPLAY: u32 = 2048;
/// Continuing an archived conversation: `Continue`, its continued frame and the `Continued` push (task T352).
pub const FEATURE_CONTINUE: u32 = 8192;
/// The first byte of a continued frame (task T352).
pub const CONTINUED_TAG: u8 = 142;
/// Personal room settings: `SetRoomSetting`, `ListRoomSettings` and the `RoomSettings` push (task T346).
pub const FEATURE_ROOM_SETTINGS: u32 = 4096;
/// Meetings and the calendar: the meeting requests, the meetings frame and the `MeetingLine` push (task T370a).
pub const FEATURE_MEETINGS: u32 = 16384;
/// Personal activity snapshots and a seen position shared across devices (T347).
pub const FEATURE_ACTIVITY: u32 = 32768;
/// Staff management and lobby notifications for guest meetings (T370c), alongside `FEATURE_MEETINGS`.
pub const FEATURE_GUEST_MEETINGS: u32 = 65536;
/// Windows of current messages older than the ones a client holds: `Window` (task T353).
pub const FEATURE_OLDER_MESSAGES: u32 = 131_072;
/// Making group rooms and finding the people to put in them: `FindPeople` and `CreateRoom` (task T317).
pub const FEATURE_CREATE_ROOMS: u32 = 262_144;
/// Direct messages: `OpenDirect`, and the directs frame after every room list (task T318).
pub const FEATURE_DIRECT: u32 = 524_288;
/// Who is in a room: `ListMembers`, `ChangeMember` and the `push::Push::RoomLine` a change writes (task T319a).
pub const FEATURE_MEMBERS: u32 = 1_048_576;
/// A room's name and topic: `DescribeRoom`, and the details frame after every room list (task T319c).
pub const FEATURE_ROOM_DETAILS: u32 = 2_097_152;
/// One request that says which rooms changed: `RoomStamps` and its stamps frame (task T354). 1_048_576 and 2_097_152 are
/// taken by room membership and naming.
pub const FEATURE_ROOM_STAMPS: u32 = 4_194_304;
/// Renewing a device certificate: `RenewCertificate` (task T242).
pub const FEATURE_RENEWAL: u32 = 8_388_608;
/// Quote replies: `Quote`, the `Quoted` push, and quote records in current pages (task T342a).
pub const FEATURE_QUOTES: u32 = 16_777_216;
/// Pushes and `CallSeal` carry people's addresses of up to `MAX_AUTHOR` bytes instead of `message::MAX_NAME`.
pub const FEATURE_LONG_ADDRESSES: u32 = 33_554_432;
/// Asking for a newer version of the app: `AppUpdate` and its offer frame (task T413a).
pub const FEATURE_APP_UPDATE: u32 = 67_108_864;
/// When each message was sent: the `Sent` push after every new message and the time in every current-state record
/// (task T439). Without it only an archive's imported messages carry their times.
pub const FEATURE_MESSAGE_TIMES: u32 = 134_217_728;
/// Forwarding: `Forward`, the `Forwarded` push, and origin records in current pages (task T440).
pub const FEATURE_FORWARD: u32 = 268_435_456;
/// Important and urgent messages: `Marked`, the `Marked` push, and importance records in current pages (task T441).
pub const FEATURE_IMPORTANCE: u32 = 536_870_912;
/// The server tells everyone in a room of a mention of `@everyone`, and knows mentions of a whole address (T442, `mention`).
pub const FEATURE_MENTIONS: u32 = 1_073_741_824;
/// The last bit there is: this side has a second set of features, which `MoreFeatures` settles (task T443; `more`).
pub const FEATURE_MORE: u32 = 2_147_483_648;
/// The first byte of a saved-message page.
pub const SAVED_TAG: u8 = 136;
/// Sixteen full rendered bodies, including their metadata, fit inside `frame::MAX_FRAME`.
pub const MAX_SAVED_PAGE: usize = 16;
/// The first byte of a files frame (task T331a).
pub const FILES_TAG: u8 = 135;
/// The most files one files frame lists.
pub const MAX_LISTED_FILES: usize = 500;
/// The first byte of an id frame.
pub const ID_TAG: u8 = 133;
/// The first byte of a bytes frame (task T330d).
pub const BYTES_TAG: u8 = 134;
/// The handshake feature bit for media credentials: the media frame after `CallStart` and `CallJoin` (task T360b2).
pub const FEATURE_MEDIA: u32 = 512;
/// The first byte of a media frame (task T360b2).
pub const MEDIA_TAG: u8 = 137;
/// The longest media server address in a media frame, in bytes.
pub const MAX_MEDIA_ADDRESS: usize = 255;
/// The first byte of an answer frame (task T360b6).
pub const ANSWER_TAG: u8 = 140;
/// The longest WebRTC offer or answer (SDP) a `CallOffer` or answer frame carries, in bytes.
pub const MAX_SDP: usize = 64 * 1024;
/// The longest media credential in a media frame, in bytes (a credential with three names of the longest is 1,071).
pub const MAX_CREDENTIAL: usize = 1200;
/// The longest file name, in bytes.
pub const MAX_FILE_NAME: usize = 255;
/// The most bytes one upload chunk carries.
pub const MAX_CHUNK: usize = 256 * 1024;
/// The longest author in a hit, in bytes (an email address).
pub const MAX_AUTHOR: usize = 320;
/// The longest snippet in a hit, in bytes.
pub const MAX_SNIPPET: usize = 400;

const LIST_ROOMS: u8 = 8;
const SEARCH: u8 = 9;
const UPLOAD_BEGIN: u8 = 10;
const UPLOAD_CHUNK: u8 = 11;
const UPLOAD_FINISH: u8 = 12;
const DOWNLOAD: u8 = 14;
const POST_FILES: u8 = 15;
const REPLY: u8 = 16;
const REACT: u8 = 17;
const CALL_START: u8 = 18;
const CALL_JOIN: u8 = 19;
const CALL_HEARTBEAT: u8 = 20;
const CALL_LEAVE: u8 = 21;
const CALL_KEY: u8 = 22;
const CALL_SEAL: u8 = 23;
const LIST_FILES: u8 = 24;
const STORAGE_USE: u8 = 25;
const PIN: u8 = 26;
const SAVE_MESSAGE: u8 = 27;
const LIST_SAVED: u8 = 28;
const MARK_UNREAD: u8 = 29;
const CURRENT: u8 = 30;
const CALL_OFFER: u8 = 31;
const CONTINUE: u8 = 43;
/// `SetRoomSetting` (task T346).
pub const SET_ROOM_SETTING: u8 = 41;
/// `ListRoomSettings` (task T346).
pub const LIST_ROOM_SETTINGS: u8 = 42;
/// `RoomStamps` (task T354).
pub const ROOM_STAMPS: u8 = 61;
const MEETING_SAVE: u8 = 44;
const MEETING_CANCEL: u8 = 45;
const MEETING_LIST: u8 = 46;
const MEETING_JOIN: u8 = 47;
const LIST_ACTIVITY: u8 = 48;
const MARK_ACTIVITY_SEEN: u8 = 49;
const GUEST_MEETING_SAVE: u8 = 50;
const GUEST_LINK_CLOSE: u8 = 51;
const GUEST_LOBBY_LIST: u8 = 52;
const GUEST_LOBBY_DECIDE: u8 = 53;
const WINDOW: u8 = 54;
/// `FindPeople` (task T317).
pub const FIND_PEOPLE: u8 = 55;
/// `CreateRoom` (task T317).
pub const CREATE_ROOM: u8 = 56;
/// `OpenDirect` (task T318).
pub const OPEN_DIRECT: u8 = 57;
/// `ListMembers` (task T319a).
pub const LIST_MEMBERS: u8 = 58;
/// `ChangeMember` (task T319a).
pub const CHANGE_MEMBER: u8 = 59;
/// `DescribeRoom` (task T319c).
pub const DESCRIBE_ROOM: u8 = 60;
/// `RenewCertificate` (task T242).
pub const RENEW_CERTIFICATE: u8 = 62;
/// `ServicePost` (task T620f; tag 63 is a bootstrap request).
pub const SERVICE_POST: u8 = 64;
/// `ServiceNotify` (task T621).
pub const SERVICE_NOTIFY: u8 = 65;
/// `ServiceRead` (task T622a).
pub const SERVICE_READ: u8 = 67;
/// `ServiceReply` (task T622a).
pub const SERVICE_REPLY: u8 = 68;
/// `AppUpdate` (task T413a).
pub const APP_UPDATE: u8 = 69;
/// `Quote` (task T342a).
pub const QUOTE: u8 = 66;
/// `Forward` (task T440).
pub const FORWARD: u8 = 70;
/// `Marked` (task T441).
pub const MARKED: u8 = 71;
/// `MoreFeatures` (task T443).
pub const MORE_FEATURES: u8 = 72;
/// `SetSections` and `ListSections` (task T447).
pub const SET_SECTIONS: u8 = 73;
pub const LIST_SECTIONS: u8 = 74;
/// `ListDevices` and `EndDevice` (task T469).
pub const LIST_DEVICES: u8 = 75;
pub const END_DEVICE: u8 = 76;
/// `ListVersions` (task T479).
pub const LIST_VERSIONS: u8 = 77;
/// `ListCalls` (task T480).
pub const LIST_CALLS: u8 = 78;
/// `Here` and `SetStatus` (task T481).
pub const HERE: u8 = 79;
pub const SET_STATUS: u8 = 80;
/// `Writing` (task T483).
pub const WRITING: u8 = 81;
/// `Receipts` (task T485).
pub const RECEIPTS: u8 = 82;
/// `Report` and `Reports` (task T486).
pub const REPORT: u8 = 83;
pub const REPORTS: u8 = 84;
/// `Later` and `Waiting` (task T487).
pub const LATER: u8 = 85;
pub const WAITING: u8 = 86;
/// `PostPoll`, `Polls`, `Vote` and `ClosePoll` (task T488).
pub const POST_POLL: u8 = 87;
pub const POLLS: u8 = 88;
pub const VOTE: u8 = 89;
pub const CLOSE_POLL: u8 = 90;
/// `Find` (task T492).
pub const FIND: u8 = 91;
/// `FindFiles` (task T493).
pub const FIND_FILES: u8 = 92;
/// `ServiceRoom` (task T494).
pub const SERVICE_ROOM: u8 = 93;
/// `LookInto` (task T495).
pub const LOOK_INTO: u8 = 94;
/// `Feedback` (task T506).
pub const FEEDBACK: u8 = 95;
/// `CallAct` (task T510).
pub const CALL_ACT: u8 = 96;
/// `SetAbsence` (task T513).
pub const SET_ABSENCE: u8 = 97;
/// `ListGroups` (task T520).
pub const LIST_GROUPS: u8 = 98;
/// `Team` (task T533).
pub const CREATE_TEAM: u8 = 99;
pub const ADD_CHANNEL: u8 = 100;
pub const RENAME_TEAM: u8 = 101;
/// `Request::Team` with a private `TeamAsk::AddChannel` (task T536).
pub const ADD_PRIVATE_CHANNEL: u8 = 102;
/// `Request::Team` with a `TeamAsk::Share` (task T539).
pub const SHARE_CHANNEL: u8 = 103;
/// `Request::Team` with a `TeamAsk::CreateLike` (task T556).
pub const CREATE_TEAM_LIKE: u8 = 115;
/// `Library` (task T541).
pub const LIST_FOLDER: u8 = 104;
pub const LIST_DOCUMENT: u8 = 105;
pub const CHANGE_LIBRARY: u8 = 106;
/// `Request::Library` with an `Ask::Take` (task T543).
pub const TAKE_FILE: u8 = 107;
/// `Request::Library` with an `Ask::Find` (task T546).
pub const FIND_DOCUMENTS: u8 = 108;
/// `Request::Library` with an `Ask::Share` (task T544).
pub const SHARE_DOCUMENT: u8 = 109;
/// `ServiceRooms` (task T551).
pub const SERVICE_ROOMS: u8 = 110;
/// `ServiceDirect` (task T552).
pub const SERVICE_DIRECT: u8 = 111;
/// `ServiceSuggest`, `ServiceSuggestions` and `Suggestions` (task T553).
pub const SERVICE_SUGGEST: u8 = 112;
pub const SERVICE_SUGGESTIONS: u8 = 113;
pub const SUGGESTIONS: u8 = 114;
/// `Attendance` (task T557).
pub const ATTENDANCE: u8 = 116;
/// `MeetingNotes` (task T558).
pub const MEETING_NOTES: u8 = 117;
/// `WorkHours` (task T559).
pub const WORK_HOURS: u8 = 118;
/// `Directory` (task T560).
pub const DIRECTORY: u8 = 119;
/// `Picture` (task T561).
pub const PICTURE: u8 = 120;
pub const REPEAT: u8 = 121;
/// `MeetingRoles` (task T566).
pub const MEETING_ROLES: u8 = 122;
/// `MeetingSeries` (task T569).
pub const MEETING_SERIES: u8 = 123;
/// `MeetingAnswers` (task T570).
pub const MEETING_ANSWERS: u8 = 124;
/// `FreeTimes` (task T571).
pub const FREE_TIMES: u8 = 125;
/// `Administer` (task T572).
pub const ADMINISTER: u8 = 126;
/// `LinkPreviews` (task T579).
pub const LINK_PREVIEWS: u8 = 127;
/// `CallReport` (task T580).
pub const CALL_REPORT: u8 = 128;
/// `AppPackage` (task T598).
pub const APP_PACKAGE: u8 = 129;
/// `DeviceCode` (task T630).
pub const DEVICE_CODE: u8 = 130;
/// `GuestLinkPlace` (task T370r).
pub const GUEST_LINK_PLACE: u8 = 131;
/// `ServicePostFiles` (task T635).
pub const SERVICE_POST_FILES: u8 = 132;
/// `Stickers` (task T641).
pub const STICKERS: u8 = 133;
/// `Tabs` (task T645).
pub const TABS: u8 = 134;
/// `Venues` (task T648).
pub const VENUES: u8 = 135;
/// `ServerLook` (task T653).
pub const SERVER_LOOK: u8 = 136;
pub const MAY_DO: u8 = 137;
/// The largest sealed sender key a `CallSeal` carries.
pub const MAX_SEALED: usize = 256;
/// The most files one `PostFiles` attaches (task T330c).
pub const MAX_POST_FILES: usize = 10;

/// A request. `ListRooms` asks for the rooms the signed-in person is a member of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Post {
        room: String,
        text: String,
    },
    Edit {
        room: String,
        target: u64,
        text: String,
    },
    Delete {
        room: String,
        target: u64,
    },
    Sync {
        room: String,
        cursor: u64,
    },
    MarkRead {
        room: String,
        cursor: u64,
    },
    /// Set this person's read position just before the target, or newest live other-author message for target zero.
    MarkUnread {
        room: String,
        target: u64,
    },
    /// The newest bounded current-message window, independent of the retained event tail (T345).
    Current {
        room: String,
    },
    /// Current messages strictly between two cursors, chosen by `from` (task T353).
    Window {
        room: String,
        after: u64,
        before: u64,
        from: WindowFrom,
    },
    /// Turn one of the asking person's own settings for a room on or off (task T346).
    SetRoomSetting {
        room: String,
        setting: crate::room_settings::RoomSetting,
        on: bool,
    },
    /// The asking person's settings for every room `ListRooms` lists (task T346).
    ListRoomSettings,
    /// Settle the second set of features (task T443; `more`).
    MoreFeatures {
        features: u64,
    },
    /// The asking person's sections of their room list from now on, if `base` is still the revision of what they were
    /// (task T447; `sections`).
    SetSections {
        base: u64,
        sections: Vec<crate::sections::Section>,
    },
    /// The asking person's sections, unless `known` is still their revision (task T447).
    ListSections {
        known: u64,
    },
    /// The asking person's devices (task T469; `devices`).
    ListDevices,
    /// Sign out or remove devices of the asking person (task T469).
    EndDevice {
        end: crate::devices::EndDevice,
    },
    /// What the message at `target` said before it was edited (task T479; `versions`).
    ListVersions {
        room: String,
        target: u64,
        before: u32,
    },
    /// The calls the asking person had or missed, or only the missed ones (task T480; `call_history`).
    ListCalls {
        missed: bool,
        before: u64,
    },
    /// The person last used this device `idle_s` seconds ago; who else is there, unless `known` is still the answer (task
    /// T481; `presence`).
    Here {
        idle_s: u32,
        known: u64,
    },
    /// What the asking person shows from now on, for `minutes` or, with 0, until they change it (task T481).
    SetStatus {
        choice: crate::presence::Choice,
        text: String,
        minutes: u32,
    },
    /// When the asking person is out of office, or that they are not (task T513; `presence`).
    SetAbsence {
        absence: Option<crate::presence::Absence>,
    },
    /// The groups that have people in `room` (task T520; `people_groups`).
    ListGroups {
        room: String,
    },
    /// Make a team, or add a channel to one, or rename one (task T533; `teams`).
    Team(TeamAsk),
    /// Read or change the library of a room (task T541; `library`).
    Library(crate::library::Ask),
    /// Who else writes a message in `room` now; with `writing`, the asking person does (task T483; `writing`).
    Writing {
        room: String,
        writing: bool,
    },
    /// How far the others in `room` have read, or, with an empty one, only the person's own choice; `set` changes that first:
    /// whether they show others what they read and see what others did (task T485; `receipts`).
    Receipts {
        room: String,
        set: Option<bool>,
    },
    /// Tell the moderators about the message at `target`, with what the person writes about it (task T486; `reports`).
    Report {
        room: String,
        target: u64,
        reason: String,
    },
    /// The open reports, for a moderator, who can first do something with the one of a number (task T486; `reports`).
    Reports {
        handle: Option<(crate::reports::Handle, u64)>,
    },
    /// Ask `poll` in a room (task T488; `polls`).
    PostPoll {
        room: String,
        poll: crate::polls::NewPoll,
    },
    /// The polls of a room, if they changed since `version`, and who chose what in the one at `names` (0: in none).
    Polls {
        room: String,
        version: u64,
        names: u64,
    },
    /// Choose in the poll at `cursor`: these and no others, or nothing (task T488).
    Vote {
        room: String,
        cursor: u64,
        choices: u16,
    },
    /// Nobody can choose in the poll at `cursor` any more (task T488).
    ClosePoll {
        room: String,
        cursor: u64,
    },
    /// The messages that a search is about, one page of them (task T492; `find`).
    Find(crate::find::Ask),
    /// The files in the person's rooms, one page of them (task T493; `file_pages`).
    FindFiles(crate::file_pages::Ask),
    /// The server's rooms, or what is written in one, for a moderator who need not be in it (task T495; `look_into`).
    LookInto(crate::look_into::Ask),
    /// What the person says about the app, for whoever the server passes that on to (task T506; `feedback`).
    Feedback(crate::feedback::Feedback),
    /// Do something in call `call` of `room` besides speaking, and hear how the call is (task T510; `call_acts`).
    CallAct {
        room: String,
        call: u64,
        act: crate::call_acts::CallAct,
    },
    /// Send a message at a time to come (task T487; `later`).
    Later {
        draft: crate::later::Draft,
    },
    /// Send a message at a time to come, and again at each time of `repeat` (task T563; `later`).
    Repeat {
        draft: crate::later::Draft,
        repeat: crate::later::Repeat,
    },
    /// The person's messages that wait to be sent, after doing `act` with one of them (task T487; `later`).
    Waiting {
        act: Option<crate::later::Act>,
    },
    /// For every room `ListRooms` lists, its head and the asking person's change stamp (task T354).
    RoomStamps,
    Ping,
    ListRooms,
    /// Messages the signed-in person can read, by the words they begin with (task T320b).
    Search {
        query: String,
    },
    /// Start uploading a file of `size` bytes whose SHA-256 is `sha256` to `room` (task T330b).
    UploadBegin {
        room: String,
        name: String,
        size: u64,
        sha256: [u8; 32],
    },
    /// Part of an upload, at `offset`.
    UploadChunk {
        upload: [u8; 16],
        offset: u64,
        bytes: Vec<u8>,
    },
    /// Finish an upload: the file is recorded once its bytes check out.
    UploadFinish {
        upload: [u8; 16],
    },
    /// Post `text` with `files`, the poster's own unattached uploads in `room` (task T330c). `text` may be empty.
    PostFiles {
        room: String,
        text: String,
        files: Vec<[u8; 16]>,
    },
    /// Post what `post` says (a `Post`, `PostFiles`, `Quote` or `Reply`), marked important or urgent (task T441).
    Marked {
        importance: crate::importance::Importance,
        post: Box<Request>,
    },
    /// Copy the live message at `cursor` in the room `from` to the room `to`, with its files (task T440).
    Forward {
        from: String,
        cursor: u64,
        to: String,
    },
    /// Post `text` in `room` with `files` (there may be none), quoting the live message at `quoted` there (task T342a).
    Quote {
        room: String,
        quoted: u64,
        text: String,
        files: Vec<[u8; 16]>,
    },
    /// Reply to the top-level message at `parent` in `room`, in its thread (task T340a).
    Reply {
        room: String,
        parent: u64,
        text: String,
    },
    /// Add (`on`) or take back the signed-in person's `reaction` (a code, see `push::REACTIONS`) on the message at
    /// `target` in `room` (task T341a).
    React {
        room: String,
        target: u64,
        reaction: crate::reaction::Reaction,
        on: bool,
    },
    /// Start a call in `room`, or join its open one (task T360a1).
    CallStart {
        room: String,
        video: bool,
    },
    /// Join the open call `call` of `room`.
    CallJoin {
        room: String,
        call: u64,
    },
    /// Say "still here" in call `call` of `room` (docs/CALLS.md liveness).
    CallHeartbeat {
        room: String,
        call: u64,
    },
    /// Leave call `call` of `room`.
    CallLeave {
        room: String,
        call: u64,
    },
    /// This device's X25519 public key for call `call` of `room`, for others to seal their keys to (task T360d2).
    CallKey {
        room: String,
        call: u64,
        public: [u8; 32],
    },
    /// The sender's key `kid` for call `call`, sealed to participant `to` (task T360d2).
    CallSeal {
        room: String,
        call: u64,
        to: String,
        kid: u64,
        sealed: Vec<u8>,
    },
    /// The files on messages in the signed-in person's rooms (task T331a).
    ListFiles,
    /// How much storage the signed-in person's files take, and their quota (task T332a).
    StorageUse,
    /// Replace the room's pin, or clear it only when it still names `target` (task T343).
    Pin {
        room: String,
        target: u64,
        on: bool,
    },
    /// Add or remove a personal bookmark. It changes no room timeline (task T343).
    SaveMessage {
        room: String,
        target: u64,
        on: bool,
    },
    /// The next saved-message page after this room/cursor pair; empty room and zero start a list (task T343).
    ListSaved {
        after_room: String,
        after_cursor: u64,
    },
    /// Recent activity and counters for the signed-in person (T347).
    ListActivity {
        filter: ActivityFilter,
    },
    /// Acknowledge activity through the head of a retrieved snapshot, including if more has arrived (T347).
    MarkActivitySeen {
        through: u64,
    },
    /// Up to `length` bytes of file `file` from `offset` (task T330d).
    Download {
        file: [u8; 16],
        offset: u64,
        length: u32,
    },
    /// The people with an account here whose address contains `query` (task T317).
    FindPeople {
        query: String,
    },
    /// Make a group room named `name`, owned by the person asking, with `people` as members (task T317).
    CreateRoom {
        name: String,
        people: Vec<String>,
    },
    /// Find or make the direct message with `person`; empty for the asking person's own notes (task T318).
    OpenDirect {
        person: String,
    },
    /// Who is in `room`, with their roles (task T319a).
    ListMembers {
        room: String,
    },
    /// Make one `change` to `person` in `room` (task T319a).
    ChangeMember {
        room: String,
        person: String,
        change: crate::members::MemberChange,
        /// The role the asker last saw `person` have.
        seen: crate::members::MemberRole,
    },
    /// Give `room` the name or the topic `text` (task T319c).
    DescribeRoom {
        room: String,
        what: crate::room_details::Detail,
        text: String,
    },
    /// Is there a newer version of this app, and may this one still be used (task T413a)?
    AppUpdate {
        /// `std::env::consts::OS` there.
        platform: String,
        version: String,
    },
    /// A new certificate for this device's key: `csr` is a DER PKCS#10 request signed with it (task T242).
    RenewCertificate {
        csr: Vec<u8>,
    },
    /// Post `text` in `room` as the service account this connection belongs to, once for `key` (task T620f).
    ServicePost {
        room: String,
        key: String,
        text: String,
    },
    /// Post `text` with `files` in `room` as the service account this connection belongs to, once for `key` (task T635).
    ServicePostFiles {
        room: String,
        key: String,
        text: String,
        files: Vec<crate::service_post::FileOf>,
    },
    /// Post `text` for `person`, in their own room `room_name`, as the service account this connection belongs to, once
    /// for `key` (task T621).
    ServiceNotify {
        person: String,
        room_name: String,
        key: String,
        text: String,
    },
    /// The messages of `room` that changed after the position `after`, for a service account (task T622a).
    ServiceRead {
        room: String,
        after: u64,
    },
    /// Post `text` in `room` as this connection's service account, quoting the message at `quoted`, once for `key`
    /// (task T622a).
    ServiceReply {
        room: String,
        quoted: u64,
        key: String,
        text: String,
    },
    /// The room of `record`, a record in another system, for this connection's service account: made with `name` when
    /// there is none, and `people` put in it (task T494).
    ServiceRoom {
        record: String,
        name: String,
        people: Vec<String>,
    },
    /// Post `text` in the direct message of this connection's service account and `person`, once for `key` (task T552).
    ServiceDirect {
        person: String,
        key: String,
        text: String,
    },
    /// Suggest a message to a person, as this connection's service account (task T553).
    ServiceSuggest(crate::suggestions::Suggest),
    /// What became of what this connection's service account suggested, after taking `withdraw` back.
    ServiceSuggestions {
        withdraw: Option<u64>,
    },
    /// The messages that services suggest to this connection's person.
    Suggestions,
    /// The rooms this connection's service account is in, by short name, from the first after `after` on (task T551).
    ServiceRooms {
        after: String,
    },
    /// Continue the archive room `archive` as an active conversation (task T352).
    Continue {
        archive: String,
    },
    /// This device's WebRTC `offer` for call `call` of `room`, with the media `credential` it was given, for the
    /// media server (task T360b6).
    CallOffer {
        room: String,
        call: u64,
        credential: Vec<u8>,
        offer: String,
    },
    /// Schedule a meeting in `room` (`meeting` and `version` 0), or edit meeting `meeting` last seen at `version`
    /// (task T370a). `start_ms` is UTC; `duration` is in minutes.
    MeetingSave {
        room: String,
        meeting: u64,
        version: u64,
        start_ms: u64,
        duration: u16,
        title: String,
        agenda: String,
    },
    /// Cancel meeting `meeting` of `room`, last seen at `version` (task T370a).
    MeetingCancel {
        room: String,
        meeting: u64,
        version: u64,
    },
    /// The meetings in the signed-in person's rooms that overlap `from_ms` to `to_ms`, UTC (task T370a).
    MeetingList {
        from_ms: u64,
        to_ms: u64,
    },
    /// Join meeting `meeting`'s call: its room's open call, or a new one (task T370a).
    MeetingJoin {
        meeting: u64,
    },
    /// Who came to meeting `meeting`, and when (task T557; `attendance`).
    Attendance {
        meeting: u64,
    },
    /// Read or save the notes of a meeting (task T558; `meeting_notes`).
    MeetingNotes(NotesAsk),
    /// How meeting `meeting`'s call will begin, after doing `act`, one about roles, or `Look` (task T566; `call_roles`).
    MeetingRoles {
        meeting: u64,
        act: crate::call_acts::CallAct,
    },
    /// Make, look for, change or cancel meetings that repeat (task T569; `series`).
    MeetingSeries(crate::series::SeriesAct),
    /// Say whether the person comes to a meeting, or ask who does (task T570; `answers`).
    MeetingAnswers(crate::answers::AnswerAct),
    /// When the people of a room are taken (task T571; `free_times`).
    FreeTimes(crate::free_times::TimesAsk),
    /// Look after the people of the server (task T572; `administration`).
    Administer(crate::administration::AdminAct),
    /// What is behind these addresses (task T579; `link_previews`).
    LinkPreviews(Vec<String>),
    /// How the organization wants the app to look, unless it is the look with this hash (task T653; `server_look`).
    ServerLook(crate::server_look::LookHash),
    /// What the organization does not let this person do (task T656; `rules`).
    MayDo,
    /// How the sound of a call was for this person (task T580; `call_report`).
    CallReport {
        call: u64,
        report: crate::call_report::CallReport,
    },
    /// Some bytes of a newer version of the app (task T598; `app_update`).
    AppPackage(crate::app_update::PackagePart),
    /// Make an invitation for another device of this person, who proves with their authenticator's code that it is them
    /// (task T630; `devices`).
    DeviceCode(Option<crate::devices::AuthenticatorCode>),
    /// Where the guest link of `meeting` leads, without its code (task T370r; `guest`).
    GuestLinkPlace {
        meeting: u64,
    },
    /// Read when people work, or give the person's own hours (task T559; `work_hours`).
    WorkHours(crate::work_hours::HoursAsk),
    /// Find people, read a card, or give the person's own details (task T560; `directory`).
    Directory(crate::directory::DirectoryAsk),
    /// List who has a profile picture, read one, or give the person's own (task T561; `pictures`).
    Picture(crate::pictures::PictureAsk),
    /// The server's stickers: list them, add one, or take one away (task T641).
    Stickers(crate::stickers::StickerAsk),
    /// The places to meet: list or change them, or which meetings have one (task T648).
    Venues(crate::venues::VenueAsk),
    /// The tabs of a room: list or change them, or read or save the notes of one (task T645).
    Tabs {
        room: String,
        ask: crate::tabs::TabAsk,
    },
    /// Explicitly create a guest meeting or update its lobby setting (T370c).
    GuestMeetingSave {
        change: GuestMeetingChange,
    },
    /// Close a guest link at the observed lobby revision (T370c).
    GuestLinkClose {
        meeting: u64,
        revision: u64,
    },
    /// Ask for the guest roster of a meeting the staff member can manage (T370c).
    GuestLobbyList {
        meeting: u64,
    },
    /// Admit or decline a waiting guest, or remove an admitted guest (T370c).
    GuestLobbyDecide {
        meeting: u64,
        guest: u64,
        revision: u64,
        decision: GuestDecision,
    },
}

/// Which messages of its range a `Window` asks for (task T353).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowFrom {
    /// The range's newest messages.
    Newest,
    /// The range's oldest messages.
    Oldest,
    /// The message at this cursor with those on both sides of it; as `Newest` when the range has no such message.
    Around(u64),
}

/// One message a search found (task T320b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub room: String,
    /// The message's own cursor.
    pub cursor: u64,
    pub author: String,
    /// The start of the message's current plain text.
    pub snippet: String,
}

/// A bookmark resolved against its message's current state, never a copied historical body (task T343).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedMessage {
    pub room: String,
    pub cursor: u64,
    pub author: String,
    pub html: String,
    pub edited: bool,
}

/// One page, in ascending `(room, cursor)` order. Continue after its final message when `more` is true.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedPage {
    pub messages: Vec<SavedMessage>,
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Response {
    Ok { cursor: u64 },
    Error { code: u16, detail: String },
}

pub(crate) fn write_str(out: &mut Vec<u8>, s: &str, min: usize, max: usize) -> Result<(), CodecError> {
    let b = s.as_bytes();
    if b.len() < min || b.len() > max {
        return Err(CodecError::FieldLength);
    }
    out.extend_from_slice(&(b.len() as u16).to_be_bytes());
    out.extend_from_slice(b);
    Ok(())
}

pub(crate) fn read_string(bytes: &[u8], pos: &mut usize, min: usize, max: usize) -> Result<String, CodecError> {
    if *pos + 2 > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let len = u16::from_be_bytes([bytes[*pos], bytes[*pos + 1]]) as usize;
    *pos += 2;
    if len < min || len > max {
        return Err(CodecError::FieldLength);
    }
    if *pos + len > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let s = std::str::from_utf8(&bytes[*pos..*pos + len]).map_err(|_| CodecError::BadUtf8)?;
    *pos += len;
    Ok(s.to_owned())
}

pub(crate) fn read_u64(bytes: &[u8], pos: &mut usize) -> Result<u64, CodecError> {
    if *pos + 8 > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let value = u64::from_be_bytes([
        bytes[*pos],
        bytes[*pos + 1],
        bytes[*pos + 2],
        bytes[*pos + 3],
        bytes[*pos + 4],
        bytes[*pos + 5],
        bytes[*pos + 6],
        bytes[*pos + 7],
    ]);
    *pos += 8;
    Ok(value)
}

pub(crate) fn read_array<const N: usize>(bytes: &[u8], pos: &mut usize) -> Result<[u8; N], CodecError> {
    let end = pos.checked_add(N).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
    let mut array = [0u8; N];
    array.copy_from_slice(&bytes[*pos..end]);
    *pos = end;
    Ok(array)
}

pub(crate) fn read_u32(bytes: &[u8], pos: &mut usize) -> Result<u32, CodecError> {
    if *pos + 4 > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let value = u32::from_be_bytes([bytes[*pos], bytes[*pos + 1], bytes[*pos + 2], bytes[*pos + 3]]);
    *pos += 4;
    Ok(value)
}

/// `FieldLength` if a field is outside its range.
pub fn encode_request(id: u32, request: &Request) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    match request {
        Request::Post { room, text } => {
            out.push(1);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            write_str(&mut out, text, 0, MAX_BODY)?;
        }
        Request::Edit { room, target, text } => {
            out.push(2);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&target.to_be_bytes());
            write_str(&mut out, text, 0, MAX_BODY)?;
        }
        Request::Delete { room, target } => {
            out.push(3);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&target.to_be_bytes());
        }
        Request::Sync { room, cursor } => {
            out.push(4);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
        }
        Request::MarkRead { room, cursor } => {
            out.push(5);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
        }
        Request::MarkUnread { room, target } => {
            out.push(MARK_UNREAD);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&target.to_be_bytes());
        }
        Request::Current { room } => {
            out.push(CURRENT);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
        }
        Request::Window { room, after, before, from } => {
            out.push(WINDOW);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&after.to_be_bytes());
            out.extend_from_slice(&before.to_be_bytes());
            match from {
                WindowFrom::Newest => out.push(0),
                WindowFrom::Oldest => out.push(1),
                WindowFrom::Around(target) => {
                    out.push(2);
                    out.extend_from_slice(&target.to_be_bytes());
                }
            }
        }
        Request::FindPeople { query } => {
            out.push(FIND_PEOPLE);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, query, 0, MAX_QUERY)?;
        }
        Request::CreateRoom { name, people } => {
            if people.len() > crate::new_room::MAX_ROOM_PEOPLE {
                return Err(CodecError::FieldLength);
            }
            out.push(CREATE_ROOM);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, name, 1, crate::new_room::MAX_ROOM_NAME)?;
            crate::new_room::write_people(&mut out, people)?;
        }
        Request::OpenDirect { person } => {
            out.push(OPEN_DIRECT);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, person, 0, MAX_AUTHOR)?;
        }
        Request::ListMembers { room } => {
            out.push(LIST_MEMBERS);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
        }
        Request::ChangeMember { room, person, change, seen } => {
            out.push(CHANGE_MEMBER);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            write_str(&mut out, person, 1, MAX_AUTHOR)?;
            out.extend_from_slice(&[change.code(), seen.code()]);
        }
        Request::DescribeRoom { room, what, text } => {
            out.push(DESCRIBE_ROOM);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.push(what.code());
            let (least, most) = what.bounds();
            write_str(&mut out, text, least, most)?;
        }
        Request::RenewCertificate { csr } => {
            if csr.is_empty() || csr.len() > crate::bootstrap::MAX_CSR {
                return Err(CodecError::FieldLength);
            }
            out.push(RENEW_CERTIFICATE);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&(csr.len() as u16).to_be_bytes());
            out.extend_from_slice(csr);
        }
        Request::AppUpdate { platform, version } => {
            out.push(APP_UPDATE);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, platform, 1, crate::app_update::MAX_PLATFORM)?;
            write_str(&mut out, version, 1, crate::app_update::MAX_VERSION)?;
        }
        Request::ServicePost { room, key, text } => {
            out.push(SERVICE_POST);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            write_str(&mut out, key, 1, crate::service_post::MAX_KEY)?;
            write_str(&mut out, text, 0, MAX_BODY)?;
        }
        Request::ServicePostFiles { room, key, text, files } => {
            out.push(SERVICE_POST_FILES);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            write_str(&mut out, key, 1, crate::service_post::MAX_KEY)?;
            write_str(&mut out, text, 0, MAX_BODY)?;
            crate::service_post::write_files(&mut out, files)?;
        }
        Request::ServiceRead { room, after } => {
            out.push(SERVICE_READ);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&after.to_be_bytes());
        }
        Request::ServiceReply { room, quoted, key, text } => {
            out.push(SERVICE_REPLY);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&quoted.to_be_bytes());
            write_str(&mut out, key, 1, crate::service_post::MAX_KEY)?;
            write_str(&mut out, text, 0, MAX_BODY)?;
        }
        Request::ServiceNotify { person, room_name, key, text } => {
            out.push(SERVICE_NOTIFY);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, person, 1, MAX_AUTHOR)?;
            write_str(&mut out, room_name, 1, MAX_NAME)?;
            write_str(&mut out, key, 1, crate::service_post::MAX_KEY)?;
            write_str(&mut out, text, 0, MAX_BODY)?;
        }
        Request::ServiceSuggest(suggest) => {
            out.push(SERVICE_SUGGEST);
            out.extend_from_slice(&id.to_be_bytes());
            crate::suggestions::write_suggest(&mut out, suggest)?;
        }
        Request::ServiceSuggestions { withdraw } => {
            out.push(SERVICE_SUGGESTIONS);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&withdraw.unwrap_or(0).to_be_bytes());
        }
        Request::Suggestions => {
            out.push(SUGGESTIONS);
            out.extend_from_slice(&id.to_be_bytes());
        }
        Request::ServiceDirect { person, key, text } => {
            out.push(SERVICE_DIRECT);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, person, 1, MAX_AUTHOR)?;
            write_str(&mut out, key, 1, crate::service_post::MAX_KEY)?;
            write_str(&mut out, text, 0, MAX_BODY)?;
        }
        Request::ServiceRooms { after } => {
            out.push(SERVICE_ROOMS);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, after, 0, MAX_NAME)?;
        }
        Request::ServiceRoom { record, name, people } => {
            out.push(SERVICE_ROOM);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, record, 1, crate::service_post::MAX_KEY)?;
            write_str(&mut out, name, 1, crate::new_room::MAX_ROOM_NAME)?;
            if people.len() > crate::new_room::MAX_ROOM_PEOPLE {
                return Err(CodecError::FieldLength);
            }
            crate::new_room::write_people(&mut out, people)?;
        }
        Request::Continue { archive } => {
            out.push(CONTINUE);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, archive, 1, MAX_NAME)?;
        }
        Request::SetRoomSetting { room, setting, on } => {
            out.push(SET_ROOM_SETTING);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.push(setting.code());
            out.push(u8::from(*on));
        }
        Request::ListRoomSettings => {
            out.push(LIST_ROOM_SETTINGS);
            out.extend_from_slice(&id.to_be_bytes());
        }
        Request::MoreFeatures { features } => {
            out.push(MORE_FEATURES);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&features.to_be_bytes());
        }
        Request::SetSections { base, sections } => {
            out.push(SET_SECTIONS);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&base.to_be_bytes());
            crate::sections::write(&mut out, sections)?;
        }
        Request::ListSections { known } => {
            out.push(LIST_SECTIONS);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&known.to_be_bytes());
        }
        Request::ListDevices => {
            out.push(LIST_DEVICES);
            out.extend_from_slice(&id.to_be_bytes());
        }
        Request::EndDevice { end } => {
            out.push(END_DEVICE);
            out.extend_from_slice(&id.to_be_bytes());
            end.write(&mut out)?;
        }
        Request::ListVersions { room, target, before } => {
            out.push(LIST_VERSIONS);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&target.to_be_bytes());
            out.extend_from_slice(&before.to_be_bytes());
        }
        Request::ListCalls { missed, before } => {
            out.push(LIST_CALLS);
            out.extend_from_slice(&id.to_be_bytes());
            out.push(u8::from(*missed));
            out.extend_from_slice(&before.to_be_bytes());
        }
        Request::Here { idle_s, known } => {
            out.push(HERE);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&idle_s.to_be_bytes());
            out.extend_from_slice(&known.to_be_bytes());
        }
        Request::Writing { room, writing } => {
            out.push(WRITING);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.push(u8::from(*writing));
        }
        Request::Receipts { room, set } => {
            out.push(RECEIPTS);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 0, MAX_NAME)?;
            out.push(match set {
                None => 0,
                Some(true) => 1,
                Some(false) => 2,
            });
        }
        Request::Report { room, target, reason } => {
            out.push(REPORT);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&target.to_be_bytes());
            write_str(&mut out, reason, 0, crate::reports::MAX_REASON)?;
        }
        Request::PostPoll { room, poll } => {
            out.push(POST_POLL);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            crate::polls::write_new(&mut out, poll)?;
        }
        Request::Polls { room, version, names } => {
            out.push(POLLS);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&version.to_be_bytes());
            out.extend_from_slice(&names.to_be_bytes());
        }
        Request::Vote { room, cursor, choices } => {
            out.push(VOTE);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&choices.to_be_bytes());
        }
        Request::ClosePoll { room, cursor } => {
            out.push(CLOSE_POLL);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
        }
        Request::Find(ask) => {
            out.push(FIND);
            out.extend_from_slice(&id.to_be_bytes());
            crate::find::write_ask(&mut out, ask)?;
        }
        Request::FindFiles(ask) => {
            out.push(FIND_FILES);
            out.extend_from_slice(&id.to_be_bytes());
            crate::file_pages::write_ask(&mut out, ask)?;
        }
        Request::LookInto(ask) => {
            out.push(LOOK_INTO);
            out.extend_from_slice(&id.to_be_bytes());
            crate::look_into::write_ask(&mut out, ask)?;
        }
        Request::Feedback(feedback) => {
            out.push(FEEDBACK);
            out.extend_from_slice(&id.to_be_bytes());
            crate::feedback::write_feedback(&mut out, feedback)?;
        }
        Request::CallAct { room, call, act } => {
            out.push(CALL_ACT);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&call.to_be_bytes());
            crate::call_acts::write_act(&mut out, act)?;
        }
        Request::Later { draft } => {
            out.push(LATER);
            out.extend_from_slice(&id.to_be_bytes());
            crate::later::write_draft(&mut out, draft)?;
        }
        Request::MeetingSeries(act) => {
            out.push(MEETING_SERIES);
            out.extend_from_slice(&id.to_be_bytes());
            crate::series::write_series(&mut out, act)?;
        }
        Request::MeetingAnswers(act) => {
            out.push(MEETING_ANSWERS);
            out.extend_from_slice(&id.to_be_bytes());
            crate::answers::write_answers(&mut out, act)?;
        }
        Request::FreeTimes(ask) => {
            out.push(FREE_TIMES);
            out.extend_from_slice(&id.to_be_bytes());
            crate::free_times::write_ask(&mut out, ask)?;
        }
        Request::Administer(act) => {
            out.push(ADMINISTER);
            out.extend_from_slice(&id.to_be_bytes());
            crate::administration::write_act(&mut out, act)?;
        }
        Request::LinkPreviews(addresses) => {
            out.push(LINK_PREVIEWS);
            out.extend_from_slice(&id.to_be_bytes());
            crate::link_previews::write_ask(&mut out, addresses)?;
        }
        Request::CallReport { call, report } => {
            out.push(CALL_REPORT);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&call.to_be_bytes());
            crate::call_report::write_report(&mut out, report)?;
        }
        Request::AppPackage(part) => {
            out.push(APP_PACKAGE);
            out.extend_from_slice(&id.to_be_bytes());
            crate::app_update::write_part(&mut out, part)?;
        }
        Request::ServerLook(have) => {
            out.push(SERVER_LOOK);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(have);
        }
        Request::MayDo => {
            out.push(MAY_DO);
            out.extend_from_slice(&id.to_be_bytes());
        }
        Request::DeviceCode(code) => {
            out.push(DEVICE_CODE);
            out.extend_from_slice(&id.to_be_bytes());
            crate::devices::write_code(&mut out, code.as_ref());
        }
        Request::GuestLinkPlace { meeting } => {
            out.push(GUEST_LINK_PLACE);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&meeting.to_be_bytes());
        }
        Request::MeetingRoles { meeting, act } => {
            out.push(MEETING_ROLES);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&meeting.to_be_bytes());
            crate::call_acts::write_act(&mut out, act)?;
        }
        Request::Repeat { draft, repeat } => {
            out.push(REPEAT);
            out.extend_from_slice(&id.to_be_bytes());
            crate::later::write_draft(&mut out, draft)?;
            crate::later::write_repeat(&mut out, repeat)?;
        }
        Request::Waiting { act } => {
            out.push(WAITING);
            out.extend_from_slice(&id.to_be_bytes());
            let (what, number, at_ms, text) = match act {
                None => (0, 0, 0, ""),
                Some(crate::later::Act::Remove(number)) => (1, *number, 0, ""),
                Some(crate::later::Act::Change { number, at_ms, text }) => (2, *number, *at_ms, text.as_str()),
            };
            out.push(what);
            out.extend_from_slice(&number.to_be_bytes());
            out.extend_from_slice(&at_ms.to_be_bytes());
            write_str(&mut out, text, 0, MAX_BODY)?;
        }
        Request::Reports { handle } => {
            out.push(REPORTS);
            out.extend_from_slice(&id.to_be_bytes());
            let (what, number) = match handle {
                None => (0, 0),
                Some((crate::reports::Handle::Close, number)) => (1, *number),
                Some((crate::reports::Handle::Delete, number)) => (2, *number),
            };
            out.push(what);
            out.extend_from_slice(&number.to_be_bytes());
        }
        Request::SetStatus { choice, text, minutes } => {
            out.push(SET_STATUS);
            out.extend_from_slice(&id.to_be_bytes());
            crate::presence::write_choice(&mut out, *choice, text)?;
            out.extend_from_slice(&minutes.to_be_bytes());
        }
        Request::SetAbsence { absence } => {
            out.push(SET_ABSENCE);
            out.extend_from_slice(&id.to_be_bytes());
            crate::presence::write_absence(&mut out, absence.as_ref())?;
        }
        Request::ListGroups { room } => {
            out.push(LIST_GROUPS);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
        }
        Request::Team(ask) => {
            out.push(match ask {
                TeamAsk::Create { .. } => CREATE_TEAM,
                TeamAsk::CreateLike { .. } => CREATE_TEAM_LIKE,
                TeamAsk::AddChannel { private: false, .. } => ADD_CHANNEL,
                TeamAsk::AddChannel { private: true, .. } => ADD_PRIVATE_CHANNEL,
                TeamAsk::Rename { .. } => RENAME_TEAM,
                TeamAsk::Share { .. } => SHARE_CHANNEL,
            });
            out.extend_from_slice(&id.to_be_bytes());
            ask.write(&mut out)?;
        }
        Request::Library(ask) => {
            out.push(match ask {
                crate::library::Ask::Folder { .. } => LIST_FOLDER,
                crate::library::Ask::Versions { .. } => LIST_DOCUMENT,
                crate::library::Ask::Change { .. } => CHANGE_LIBRARY,
                crate::library::Ask::Take { .. } => TAKE_FILE,
                crate::library::Ask::Find(_) => FIND_DOCUMENTS,
                crate::library::Ask::Share(_) => SHARE_DOCUMENT,
            });
            out.extend_from_slice(&id.to_be_bytes());
            crate::library::write_ask(&mut out, ask)?;
        }
        Request::RoomStamps => {
            out.push(ROOM_STAMPS);
            out.extend_from_slice(&id.to_be_bytes());
        }
        Request::Ping => {
            out.push(6);
            out.extend_from_slice(&id.to_be_bytes());
        }
        Request::ListRooms => {
            out.push(LIST_ROOMS);
            out.extend_from_slice(&id.to_be_bytes());
        }
        Request::Search { query } => {
            out.push(SEARCH);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, query, 1, MAX_QUERY)?;
        }
        Request::UploadBegin { room, name, size, sha256 } => {
            out.push(UPLOAD_BEGIN);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            write_str(&mut out, name, 1, MAX_FILE_NAME)?;
            out.extend_from_slice(&size.to_be_bytes());
            out.extend_from_slice(sha256);
        }
        Request::UploadChunk { upload, offset, bytes } => {
            if bytes.is_empty() || bytes.len() > MAX_CHUNK {
                return Err(CodecError::FieldLength);
            }
            out.push(UPLOAD_CHUNK);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(upload);
            out.extend_from_slice(&offset.to_be_bytes());
            out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            out.extend_from_slice(bytes);
        }
        Request::UploadFinish { upload } => {
            out.push(UPLOAD_FINISH);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(upload);
        }
        Request::PostFiles { room, text, files } => {
            if files.is_empty() || files.len() > MAX_POST_FILES {
                return Err(CodecError::FieldLength);
            }
            out.push(POST_FILES);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            write_str(&mut out, text, 0, MAX_BODY)?;
            out.push(files.len() as u8);
            for file in files {
                out.extend_from_slice(file);
            }
        }
        Request::Reply { room, parent, text } => {
            out.push(REPLY);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&parent.to_be_bytes());
            write_str(&mut out, text, 0, MAX_BODY)?;
        }
        Request::Marked { importance, post } => {
            let post = encode_request(id, post)?;
            can_be_marked(&post)?;
            out.push(MARKED);
            out.extend_from_slice(&id.to_be_bytes());
            out.push(importance.code());
            out.extend_from_slice(&post);
        }
        Request::Forward { from, cursor, to } => {
            out.push(FORWARD);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, from, 1, MAX_NAME)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            write_str(&mut out, to, 1, MAX_NAME)?;
        }
        Request::Quote { room, quoted, text, files } => {
            if files.len() > MAX_POST_FILES {
                return Err(CodecError::FieldLength);
            }
            out.push(QUOTE);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&quoted.to_be_bytes());
            write_str(&mut out, text, 0, MAX_BODY)?;
            out.push(files.len() as u8);
            files.iter().for_each(|file| out.extend_from_slice(file));
        }
        Request::React { room, target, reaction, on } => {
            out.push(REACT);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&target.to_be_bytes());
            reaction.write(&mut out)?;
            out.push(u8::from(*on));
        }
        Request::Pin { room, target, on } | Request::SaveMessage { room, target, on } => {
            out.push(if matches!(request, Request::Pin { .. }) { PIN } else { SAVE_MESSAGE });
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&target.to_be_bytes());
            out.push(u8::from(*on));
        }
        Request::ListSaved { after_room, after_cursor } => {
            if after_room.is_empty() != (*after_cursor == 0) {
                return Err(CodecError::FieldLength);
            }
            out.push(LIST_SAVED);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, after_room, 0, MAX_NAME)?;
            out.extend_from_slice(&after_cursor.to_be_bytes());
        }
        Request::ListActivity { filter } => {
            out.push(LIST_ACTIVITY);
            out.extend_from_slice(&id.to_be_bytes());
            out.push(*filter as u8);
        }
        Request::MarkActivitySeen { through } => {
            out.push(MARK_ACTIVITY_SEEN);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&through.to_be_bytes());
        }
        Request::CallKey { room, call, public } => {
            out.push(CALL_KEY);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&call.to_be_bytes());
            out.extend_from_slice(public);
        }
        Request::CallOffer { room, call, credential, offer } => {
            if credential.is_empty() || credential.len() > MAX_CREDENTIAL || offer.is_empty() || offer.len() > MAX_SDP {
                return Err(CodecError::FieldLength);
            }
            out.push(CALL_OFFER);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&call.to_be_bytes());
            out.extend_from_slice(&(credential.len() as u16).to_be_bytes());
            out.extend_from_slice(credential);
            out.extend_from_slice(&(offer.len() as u32).to_be_bytes());
            out.extend_from_slice(offer.as_bytes());
        }
        Request::CallSeal { room, call, to, kid, sealed } => {
            if sealed.is_empty() || sealed.len() > MAX_SEALED {
                return Err(CodecError::FieldLength);
            }
            out.push(CALL_SEAL);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&call.to_be_bytes());
            write_str(&mut out, to, 1, MAX_AUTHOR)?;
            out.extend_from_slice(&kid.to_be_bytes());
            out.extend_from_slice(&(sealed.len() as u16).to_be_bytes());
            out.extend_from_slice(sealed);
        }
        Request::ListFiles => {
            out.push(LIST_FILES);
            out.extend_from_slice(&id.to_be_bytes());
        }
        Request::StorageUse => {
            out.push(STORAGE_USE);
            out.extend_from_slice(&id.to_be_bytes());
        }
        Request::CallStart { room, video } => {
            out.push(CALL_START);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.push(u8::from(*video));
        }
        Request::CallJoin { room, call } | Request::CallHeartbeat { room, call } | Request::CallLeave { room, call } => {
            out.push(match request {
                Request::CallJoin { .. } => CALL_JOIN,
                Request::CallHeartbeat { .. } => CALL_HEARTBEAT,
                _ => CALL_LEAVE,
            });
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&call.to_be_bytes());
        }
        Request::MeetingSave { room, meeting, version, start_ms, duration, title, agenda } => {
            if (*meeting == 0) != (*version == 0) {
                return Err(CodecError::FieldLength);
            }
            out.push(MEETING_SAVE);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&meeting.to_be_bytes());
            out.extend_from_slice(&version.to_be_bytes());
            out.extend_from_slice(&start_ms.to_be_bytes());
            out.extend_from_slice(&duration.to_be_bytes());
            write_str(&mut out, title, 1, crate::meeting::MAX_TITLE_BYTES)?;
            write_str(&mut out, agenda, 0, MAX_BODY)?;
        }
        Request::MeetingCancel { room, meeting, version } => {
            out.push(MEETING_CANCEL);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&meeting.to_be_bytes());
            out.extend_from_slice(&version.to_be_bytes());
        }
        Request::MeetingList { from_ms, to_ms } => {
            out.push(MEETING_LIST);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&from_ms.to_be_bytes());
            out.extend_from_slice(&to_ms.to_be_bytes());
        }
        Request::Attendance { meeting } => {
            out.push(ATTENDANCE);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&meeting.to_be_bytes());
        }
        Request::WorkHours(ask) => {
            out.push(WORK_HOURS);
            out.extend_from_slice(&id.to_be_bytes());
            crate::work_hours::write_ask(&mut out, ask)?;
        }
        Request::Directory(ask) => {
            out.push(DIRECTORY);
            out.extend_from_slice(&id.to_be_bytes());
            crate::directory::write_ask(&mut out, ask)?;
        }
        Request::Stickers(ask) => {
            out.push(STICKERS);
            out.extend_from_slice(&id.to_be_bytes());
            crate::stickers::write_ask(&mut out, ask)?;
        }
        Request::Venues(ask) => {
            out.push(VENUES);
            out.extend_from_slice(&id.to_be_bytes());
            crate::venues::write_ask(&mut out, ask)?;
        }
        Request::Tabs { room, ask } => {
            out.push(TABS);
            out.extend_from_slice(&id.to_be_bytes());
            write_str(&mut out, room, 1, MAX_NAME)?;
            crate::tabs::write_ask(&mut out, ask)?;
        }
        Request::Picture(ask) => {
            out.push(PICTURE);
            out.extend_from_slice(&id.to_be_bytes());
            crate::pictures::write_ask(&mut out, ask)?;
        }
        Request::MeetingNotes(ask) => {
            let (kind, version) = match ask {
                NotesAsk::Read { known, .. } => (1, known),
                NotesAsk::Save { version, .. } => (2, version),
            };
            out.push(MEETING_NOTES);
            out.extend_from_slice(&id.to_be_bytes());
            out.push(kind);
            out.extend_from_slice(&ask.meeting().to_be_bytes());
            out.extend_from_slice(&version.to_be_bytes());
            if let NotesAsk::Save { text, .. } = ask {
                write_str(&mut out, text, 0, MAX_BODY)?;
            }
        }
        Request::MeetingJoin { meeting } => {
            out.push(MEETING_JOIN);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&meeting.to_be_bytes());
        }
        Request::GuestMeetingSave { change } => {
            out.push(GUEST_MEETING_SAVE);
            out.extend_from_slice(&id.to_be_bytes());
            match change {
                GuestMeetingChange::Create(draft) => {
                    out.push(0);
                    write_str(&mut out, &draft.room, 1, MAX_NAME)?;
                    out.extend_from_slice(&draft.start_ms.to_be_bytes());
                    out.extend_from_slice(&draft.duration.to_be_bytes());
                    write_str(&mut out, &draft.title, 1, crate::meeting::MAX_TITLE_BYTES)?;
                    write_str(&mut out, &draft.agenda, 0, MAX_BODY)?;
                    write_str(&mut out, &draft.host_name, 1, MAX_GUEST_NAME_BYTES)?;
                    out.extend_from_slice(&draft.expires_ms.to_be_bytes());
                    out.extend_from_slice(&[u8::from(draft.lobby), u8::from(draft.confirm_direct)]);
                }
                GuestMeetingChange::SetLobby { meeting, revision, lobby, confirm_direct } => {
                    out.push(1);
                    out.extend_from_slice(&meeting.to_be_bytes());
                    out.extend_from_slice(&revision.to_be_bytes());
                    out.extend_from_slice(&[u8::from(*lobby), u8::from(*confirm_direct)]);
                }
            }
        }
        Request::GuestLinkClose { meeting, revision } => {
            out.push(GUEST_LINK_CLOSE);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&meeting.to_be_bytes());
            out.extend_from_slice(&revision.to_be_bytes());
        }
        Request::GuestLobbyList { meeting } => {
            out.push(GUEST_LOBBY_LIST);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&meeting.to_be_bytes());
        }
        Request::GuestLobbyDecide { meeting, guest, revision, decision } => {
            out.push(GUEST_LOBBY_DECIDE);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&meeting.to_be_bytes());
            out.extend_from_slice(&guest.to_be_bytes());
            out.extend_from_slice(&revision.to_be_bytes());
            out.push(decision.code());
        }
        Request::Download { file, offset, length } => {
            if *length == 0 || *length as usize > MAX_CHUNK {
                return Err(CodecError::FieldLength);
            }
            out.push(DOWNLOAD);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(file);
            out.extend_from_slice(&offset.to_be_bytes());
            out.extend_from_slice(&length.to_be_bytes());
        }
    }
    Ok(out)
}

/// Whether the request that starts with these bytes posts a message, which a mark can go on (task T441). Asked before it is
/// decoded, so a request cannot nest.
fn can_be_marked(post: &[u8]) -> Result<(), CodecError> {
    match post.first() {
        Some(&(1 | POST_FILES | QUOTE | REPLY)) => Ok(()),
        Some(&other) => Err(CodecError::BadKind(other)),
        None => Err(CodecError::Truncated),
    }
}

/// Decode exactly one request. Errors in the order the bytes are read: the tag (`Truncated`, or `BadKind(tag)` for any
/// tag that is not a request's), the id, then each field in order (a string's length is checked against its range,
/// `FieldLength`, before its bytes are read; `Truncated` when bytes run out; `BadUtf8`), then `TrailingBytes`.
pub fn decode_request(bytes: &[u8]) -> Result<(u32, Request), CodecError> {
    if bytes.is_empty() {
        return Err(CodecError::Truncated);
    }
    let tag = bytes[0];
    if !(1..=6).contains(&tag)
        && !(LIST_ROOMS..=UPLOAD_FINISH).contains(&tag)
        && !matches!(
            tag,
            DOWNLOAD
                | POST_FILES
                | REPLY
                | REACT
                | PIN
                | SAVE_MESSAGE
                | LIST_SAVED
                | MARK_UNREAD
                | CURRENT
                | CALL_OFFER
                | RENEW_CERTIFICATE
                | SERVICE_POST
                | SERVICE_NOTIFY
                | SERVICE_READ
                | SERVICE_REPLY
                | APP_UPDATE
                | CONTINUE
                | SET_ROOM_SETTING
                | LIST_ROOM_SETTINGS
                | ROOM_STAMPS
                | LIST_ACTIVITY
                | MARK_ACTIVITY_SEEN
        )
        && !(CALL_START..=STORAGE_USE).contains(&tag)
        && !(MEETING_SAVE..=MEETING_JOIN).contains(&tag)
        && !(GUEST_MEETING_SAVE..=DESCRIBE_ROOM).contains(&tag)
        && tag != QUOTE
        && tag != FORWARD
        && tag != MARKED
        && tag != MORE_FEATURES
        && tag != SET_SECTIONS
        && tag != LIST_SECTIONS
        && tag != LIST_DEVICES
        && tag != END_DEVICE
        && tag != LIST_VERSIONS
        && tag != LIST_CALLS
        && tag != HERE
        && tag != SET_STATUS
        && tag != WRITING
        && tag != RECEIPTS
        && tag != REPORT
        && tag != REPORTS
        && tag != LATER
        && tag != WAITING
        && !(POST_POLL..=CLOSE_POLL).contains(&tag)
        && tag != FIND
        && tag != FIND_FILES
        && tag != SERVICE_ROOM
        && tag != LOOK_INTO
        && tag != FEEDBACK
        && tag != CALL_ACT
        && tag != SET_ABSENCE
        && tag != LIST_GROUPS
        && !(CREATE_TEAM..=MAY_DO).contains(&tag)
    {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos: usize = 1;
    let id = read_u32(bytes, &mut pos)?;
    let request = match tag {
        1 => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let text = read_string(bytes, &mut pos, 0, MAX_BODY)?;
            Request::Post { room, text }
        }
        2 => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let target = read_u64(bytes, &mut pos)?;
            let text = read_string(bytes, &mut pos, 0, MAX_BODY)?;
            Request::Edit { room, target, text }
        }
        3 => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let target = read_u64(bytes, &mut pos)?;
            Request::Delete { room, target }
        }
        4 => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let cursor = read_u64(bytes, &mut pos)?;
            Request::Sync { room, cursor }
        }
        5 => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let cursor = read_u64(bytes, &mut pos)?;
            Request::MarkRead { room, cursor }
        }
        MARK_UNREAD => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let target = read_u64(bytes, &mut pos)?;
            Request::MarkUnread { room, target }
        }
        CURRENT => Request::Current { room: read_string(bytes, &mut pos, 1, MAX_NAME)? },
        WINDOW => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let after = read_u64(bytes, &mut pos)?;
            let before = read_u64(bytes, &mut pos)?;
            let [from] = read_array(bytes, &mut pos)?;
            let from = match from {
                0 => WindowFrom::Newest,
                1 => WindowFrom::Oldest,
                2 => WindowFrom::Around(read_u64(bytes, &mut pos)?),
                other => return Err(CodecError::BadKind(other)),
            };
            Request::Window { room, after, before, from }
        }
        FIND_PEOPLE => Request::FindPeople { query: read_string(bytes, &mut pos, 0, MAX_QUERY)? },
        CREATE_ROOM => {
            let name = read_string(bytes, &mut pos, 1, crate::new_room::MAX_ROOM_NAME)?;
            let people = crate::new_room::read_people(bytes, &mut pos, crate::new_room::MAX_ROOM_PEOPLE)?;
            Request::CreateRoom { name, people }
        }
        OPEN_DIRECT => Request::OpenDirect { person: read_string(bytes, &mut pos, 0, MAX_AUTHOR)? },
        LIST_MEMBERS => Request::ListMembers { room: read_string(bytes, &mut pos, 1, MAX_NAME)? },
        CHANGE_MEMBER => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let person = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
            let [code, seen] = read_array(bytes, &mut pos)?;
            let change = crate::members::MemberChange::from_code(code).ok_or(CodecError::BadKind(code))?;
            let seen = crate::members::MemberRole::from_code(seen).ok_or(CodecError::BadKind(seen))?;
            Request::ChangeMember { room, person, change, seen }
        }
        DESCRIBE_ROOM => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let [code] = read_array(bytes, &mut pos)?;
            let what = crate::room_details::Detail::from_code(code).ok_or(CodecError::BadKind(code))?;
            let (least, most) = what.bounds();
            Request::DescribeRoom { room, what, text: read_string(bytes, &mut pos, least, most)? }
        }
        RENEW_CERTIFICATE => {
            let [high, low] = read_array::<2>(bytes, &mut pos)?;
            let length = usize::from(u16::from_be_bytes([high, low]));
            Request::RenewCertificate { csr: read_counted(bytes, &mut pos, length, crate::bootstrap::MAX_CSR)? }
        }
        APP_UPDATE => {
            let platform = read_string(bytes, &mut pos, 1, crate::app_update::MAX_PLATFORM)?;
            Request::AppUpdate { platform, version: read_string(bytes, &mut pos, 1, crate::app_update::MAX_VERSION)? }
        }
        SERVICE_POST => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let key = read_string(bytes, &mut pos, 1, crate::service_post::MAX_KEY)?;
            Request::ServicePost { room, key, text: read_string(bytes, &mut pos, 0, MAX_BODY)? }
        }
        SERVICE_POST_FILES => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let key = read_string(bytes, &mut pos, 1, crate::service_post::MAX_KEY)?;
            let text = read_string(bytes, &mut pos, 0, MAX_BODY)?;
            Request::ServicePostFiles { room, key, text, files: crate::service_post::read_files(bytes, &mut pos)? }
        }
        SERVICE_READ => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            Request::ServiceRead { room, after: read_u64(bytes, &mut pos)? }
        }
        SERVICE_REPLY => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let quoted = read_u64(bytes, &mut pos)?;
            let key = read_string(bytes, &mut pos, 1, crate::service_post::MAX_KEY)?;
            Request::ServiceReply { room, quoted, key, text: read_string(bytes, &mut pos, 0, MAX_BODY)? }
        }
        SERVICE_NOTIFY => {
            let person = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
            let room_name = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let key = read_string(bytes, &mut pos, 1, crate::service_post::MAX_KEY)?;
            Request::ServiceNotify { person, room_name, key, text: read_string(bytes, &mut pos, 0, MAX_BODY)? }
        }
        SERVICE_ROOM => {
            let record = read_string(bytes, &mut pos, 1, crate::service_post::MAX_KEY)?;
            let name = read_string(bytes, &mut pos, 1, crate::new_room::MAX_ROOM_NAME)?;
            let people = crate::new_room::read_people(bytes, &mut pos, crate::new_room::MAX_ROOM_PEOPLE)?;
            Request::ServiceRoom { record, name, people }
        }
        SERVICE_SUGGEST => Request::ServiceSuggest(crate::suggestions::read_suggest(bytes, &mut pos)?),
        SERVICE_SUGGESTIONS => Request::ServiceSuggestions { withdraw: Some(read_u64(bytes, &mut pos)?).filter(|number| *number != 0) },
        SUGGESTIONS => Request::Suggestions,
        SERVICE_DIRECT => {
            let person = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
            let key = read_string(bytes, &mut pos, 1, crate::service_post::MAX_KEY)?;
            Request::ServiceDirect { person, key, text: read_string(bytes, &mut pos, 0, MAX_BODY)? }
        }
        SERVICE_ROOMS => Request::ServiceRooms { after: read_string(bytes, &mut pos, 0, MAX_NAME)? },
        CONTINUE => Request::Continue { archive: read_string(bytes, &mut pos, 1, MAX_NAME)? },
        SET_ROOM_SETTING => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let [code, on] = read_array::<2>(bytes, &mut pos)?;
            let setting = crate::room_settings::RoomSetting::from_code(code).ok_or(CodecError::BadKind(code))?;
            let on = match on {
                0 => false,
                1 => true,
                other => return Err(CodecError::BadKind(other)),
            };
            Request::SetRoomSetting { room, setting, on }
        }
        LIST_ROOM_SETTINGS => Request::ListRoomSettings,
        ROOM_STAMPS => Request::RoomStamps,
        MORE_FEATURES => Request::MoreFeatures { features: read_u64(bytes, &mut pos)? },
        SET_SECTIONS => Request::SetSections { base: read_u64(bytes, &mut pos)?, sections: crate::sections::read(bytes, &mut pos)? },
        LIST_SECTIONS => Request::ListSections { known: read_u64(bytes, &mut pos)? },
        LIST_DEVICES => Request::ListDevices,
        END_DEVICE => Request::EndDevice { end: crate::devices::EndDevice::read(bytes, &mut pos)? },
        LIST_VERSIONS => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            Request::ListVersions { room, target: read_u64(bytes, &mut pos)?, before: read_u32(bytes, &mut pos)? }
        }
        HERE => Request::Here { idle_s: read_u32(bytes, &mut pos)?, known: read_u64(bytes, &mut pos)? },
        SET_STATUS => {
            let (choice, text) = crate::presence::read_choice(bytes, &mut pos)?;
            Request::SetStatus { choice, text, minutes: read_u32(bytes, &mut pos)? }
        }
        LIST_GROUPS => Request::ListGroups { room: read_string(bytes, &mut pos, 1, MAX_NAME)? },
        CREATE_TEAM => Request::Team(TeamAsk::read_create(bytes, &mut pos)?),
        CREATE_TEAM_LIKE => Request::Team(TeamAsk::read_create_like(bytes, &mut pos)?),
        SHARE_CHANNEL => Request::Team(TeamAsk::read_share(bytes, &mut pos)?),
        LIST_FOLDER => Request::Library(crate::library::read_folder(bytes, &mut pos)?),
        LIST_DOCUMENT => Request::Library(crate::library::read_versions_ask(bytes, &mut pos)?),
        CHANGE_LIBRARY => Request::Library(crate::library::read_change_ask(bytes, &mut pos)?),
        TAKE_FILE => Request::Library(crate::library::read_take(bytes, &mut pos)?),
        FIND_DOCUMENTS => Request::Library(crate::library::read_find(bytes, &mut pos)?),
        SHARE_DOCUMENT => Request::Library(crate::library::Ask::Share(crate::library_shares::read_ask(bytes, &mut pos)?)),
        ADD_CHANNEL | RENAME_TEAM | ADD_PRIVATE_CHANNEL => {
            let (team, name) = TeamAsk::read_names(bytes, &mut pos)?;
            Request::Team(match tag {
                RENAME_TEAM => TeamAsk::Rename { team, name },
                tag => TeamAsk::AddChannel { team, name, private: tag == ADD_PRIVATE_CHANNEL },
            })
        }
        SET_ABSENCE => Request::SetAbsence { absence: crate::presence::read_absence(bytes, &mut pos)? },
        WRITING => Request::Writing { room: read_string(bytes, &mut pos, 1, MAX_NAME)?, writing: read_bool(bytes, &mut pos)? },
        RECEIPTS => {
            let room = read_string(bytes, &mut pos, 0, MAX_NAME)?;
            let set = match read_array::<1>(bytes, &mut pos)? {
                [0] => None,
                [1] => Some(true),
                [2] => Some(false),
                [other] => return Err(CodecError::BadKind(other)),
            };
            Request::Receipts { room, set }
        }
        REPORT => Request::Report {
            room: read_string(bytes, &mut pos, 1, MAX_NAME)?,
            target: read_u64(bytes, &mut pos)?,
            reason: read_string(bytes, &mut pos, 0, crate::reports::MAX_REASON)?,
        },
        POST_POLL => Request::PostPoll { room: read_string(bytes, &mut pos, 1, MAX_NAME)?, poll: crate::polls::read_new(bytes, &mut pos)? },
        POLLS => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            Request::Polls { room, version: read_u64(bytes, &mut pos)?, names: read_u64(bytes, &mut pos)? }
        }
        VOTE => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            Request::Vote { room, cursor: read_u64(bytes, &mut pos)?, choices: u16::from_be_bytes(read_array(bytes, &mut pos)?) }
        }
        CLOSE_POLL => Request::ClosePoll { room: read_string(bytes, &mut pos, 1, MAX_NAME)?, cursor: read_u64(bytes, &mut pos)? },
        FIND => Request::Find(crate::find::read_ask(bytes, &mut pos)?),
        FIND_FILES => Request::FindFiles(crate::file_pages::read_ask(bytes, &mut pos)?),
        LOOK_INTO => Request::LookInto(crate::look_into::read_ask(bytes, &mut pos)?),
        FEEDBACK => Request::Feedback(crate::feedback::read_feedback(bytes, &mut pos)?),
        CALL_ACT => Request::CallAct {
            room: read_string(bytes, &mut pos, 1, MAX_NAME)?,
            call: read_u64(bytes, &mut pos)?,
            act: crate::call_acts::read_act(bytes, &mut pos)?,
        },
        LATER => Request::Later { draft: crate::later::read_draft(bytes, &mut pos)? },
        WAITING => {
            let [what] = read_array::<1>(bytes, &mut pos)?;
            let number = read_u64(bytes, &mut pos)?;
            let at_ms = read_u64(bytes, &mut pos)?;
            let text = read_string(bytes, &mut pos, 0, MAX_BODY)?;
            let act = match what {
                0 => None,
                1 => Some(crate::later::Act::Remove(number)),
                2 => Some(crate::later::Act::Change { number, at_ms, text }),
                other => return Err(CodecError::BadKind(other)),
            };
            Request::Waiting { act }
        }
        REPORTS => {
            let [what] = read_array::<1>(bytes, &mut pos)?;
            let number = read_u64(bytes, &mut pos)?;
            let handle = match what {
                0 => None,
                1 => Some((crate::reports::Handle::Close, number)),
                2 => Some((crate::reports::Handle::Delete, number)),
                other => return Err(CodecError::BadKind(other)),
            };
            Request::Reports { handle }
        }
        LIST_CALLS => Request::ListCalls { missed: read_bool(bytes, &mut pos)?, before: read_u64(bytes, &mut pos)? },
        6 => Request::Ping,
        LIST_ROOMS => Request::ListRooms,
        SEARCH => Request::Search { query: read_string(bytes, &mut pos, 1, MAX_QUERY)? },
        UPLOAD_BEGIN => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let name = read_string(bytes, &mut pos, 1, MAX_FILE_NAME)?;
            let size = read_u64(bytes, &mut pos)?;
            let sha256 = read_array::<32>(bytes, &mut pos)?;
            Request::UploadBegin { room, name, size, sha256 }
        }
        UPLOAD_CHUNK => {
            let upload = read_array::<16>(bytes, &mut pos)?;
            let offset = read_u64(bytes, &mut pos)?;
            let length = read_u32(bytes, &mut pos)? as usize;
            if length == 0 || length > MAX_CHUNK {
                return Err(CodecError::FieldLength);
            }
            let end = pos.checked_add(length).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
            let chunk = bytes[pos..end].to_vec();
            pos = end;
            Request::UploadChunk { upload, offset, bytes: chunk }
        }
        UPLOAD_FINISH => Request::UploadFinish { upload: read_array::<16>(bytes, &mut pos)? },
        POST_FILES => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let text = read_string(bytes, &mut pos, 0, MAX_BODY)?;
            let [count] = read_array::<1>(bytes, &mut pos)?;
            let count = usize::from(count);
            if count == 0 || count > MAX_POST_FILES {
                return Err(CodecError::FieldLength);
            }
            let mut files = Vec::with_capacity(count);
            for _ in 0..count {
                files.push(read_array::<16>(bytes, &mut pos)?);
            }
            Request::PostFiles { room, text, files }
        }
        REPLY => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let parent = read_u64(bytes, &mut pos)?;
            let text = read_string(bytes, &mut pos, 0, MAX_BODY)?;
            Request::Reply { room, parent, text }
        }
        MARKED => {
            let [importance] = read_array::<1>(bytes, &mut pos)?;
            let importance = crate::importance::Importance::from_code(importance)?;
            let post = &bytes[pos..];
            can_be_marked(post)?;
            let (inner, post) = decode_request(post)?;
            if inner != id {
                return Err(CodecError::FieldLength);
            }
            pos = bytes.len();
            Request::Marked { importance, post: Box::new(post) }
        }
        FORWARD => {
            let from = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let cursor = read_u64(bytes, &mut pos)?;
            Request::Forward { from, cursor, to: read_string(bytes, &mut pos, 1, MAX_NAME)? }
        }
        QUOTE => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let quoted = read_u64(bytes, &mut pos)?;
            let text = read_string(bytes, &mut pos, 0, MAX_BODY)?;
            let [count] = read_array::<1>(bytes, &mut pos)?;
            if usize::from(count) > MAX_POST_FILES {
                return Err(CodecError::FieldLength);
            }
            let files = (0..count).map(|_| read_array::<16>(bytes, &mut pos)).collect::<Result<_, _>>()?;
            Request::Quote { room, quoted, text, files }
        }
        REACT => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let target = read_u64(bytes, &mut pos)?;
            let reaction = crate::reaction::Reaction::read(bytes, &mut pos)?;
            let on = match read_array::<1>(bytes, &mut pos)? {
                [0] => false,
                [1] => true,
                [other] => return Err(CodecError::BadKind(other)),
            };
            Request::React { room, target, reaction, on }
        }
        PIN | SAVE_MESSAGE => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let target = read_u64(bytes, &mut pos)?;
            let on = match read_array::<1>(bytes, &mut pos)? {
                [0] => false,
                [1] => true,
                [other] => return Err(CodecError::BadKind(other)),
            };
            if tag == PIN { Request::Pin { room, target, on } } else { Request::SaveMessage { room, target, on } }
        }
        LIST_SAVED => {
            let after_room = read_string(bytes, &mut pos, 0, MAX_NAME)?;
            let after_cursor = read_u64(bytes, &mut pos)?;
            if after_room.is_empty() != (after_cursor == 0) {
                return Err(CodecError::FieldLength);
            }
            Request::ListSaved { after_room, after_cursor }
        }
        LIST_ACTIVITY => {
            let [filter] = read_array(bytes, &mut pos)?;
            Request::ListActivity { filter: ActivityFilter::try_from(filter)? }
        }
        MARK_ACTIVITY_SEEN => Request::MarkActivitySeen { through: read_u64(bytes, &mut pos)? },
        CALL_START => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let video = match read_array::<1>(bytes, &mut pos)? {
                [0] => false,
                [1] => true,
                [other] => return Err(CodecError::BadKind(other)),
            };
            Request::CallStart { room, video }
        }
        LIST_FILES => Request::ListFiles,
        STORAGE_USE => Request::StorageUse,
        CALL_KEY => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let call = read_u64(bytes, &mut pos)?;
            let public = read_array::<32>(bytes, &mut pos)?;
            Request::CallKey { room, call, public }
        }
        CALL_SEAL => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let call = read_u64(bytes, &mut pos)?;
            let to = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
            let kid = read_u64(bytes, &mut pos)?;
            let [high, low] = read_array::<2>(bytes, &mut pos)?;
            let len = usize::from(u16::from_be_bytes([high, low]));
            if len == 0 || len > MAX_SEALED {
                return Err(CodecError::FieldLength);
            }
            let end = pos.checked_add(len).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
            let sealed = bytes[pos..end].to_vec();
            pos = end;
            Request::CallSeal { room, call, to, kid, sealed }
        }
        CALL_OFFER => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let call = read_u64(bytes, &mut pos)?;
            let [high, low] = read_array::<2>(bytes, &mut pos)?;
            let credential = read_counted(bytes, &mut pos, usize::from(u16::from_be_bytes([high, low])), MAX_CREDENTIAL)?;
            let length = read_u32(bytes, &mut pos)? as usize;
            let offer = String::from_utf8(read_counted(bytes, &mut pos, length, MAX_SDP)?).map_err(|_| CodecError::BadUtf8)?;
            Request::CallOffer { room, call, credential, offer }
        }
        CALL_JOIN | CALL_HEARTBEAT | CALL_LEAVE => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let call = read_u64(bytes, &mut pos)?;
            match tag {
                CALL_JOIN => Request::CallJoin { room, call },
                CALL_HEARTBEAT => Request::CallHeartbeat { room, call },
                _ => Request::CallLeave { room, call },
            }
        }
        MEETING_SAVE => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let meeting = read_u64(bytes, &mut pos)?;
            let version = read_u64(bytes, &mut pos)?;
            let start_ms = read_u64(bytes, &mut pos)?;
            let duration = u16::from_be_bytes(read_array::<2>(bytes, &mut pos)?);
            let title = read_string(bytes, &mut pos, 1, crate::meeting::MAX_TITLE_BYTES)?;
            let agenda = read_string(bytes, &mut pos, 0, MAX_BODY)?;
            if (meeting == 0) != (version == 0) {
                return Err(CodecError::FieldLength);
            }
            Request::MeetingSave { room, meeting, version, start_ms, duration, title, agenda }
        }
        MEETING_CANCEL => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let meeting = read_u64(bytes, &mut pos)?;
            let version = read_u64(bytes, &mut pos)?;
            Request::MeetingCancel { room, meeting, version }
        }
        MEETING_LIST => {
            let from_ms = read_u64(bytes, &mut pos)?;
            let to_ms = read_u64(bytes, &mut pos)?;
            Request::MeetingList { from_ms, to_ms }
        }
        ATTENDANCE => Request::Attendance { meeting: read_u64(bytes, &mut pos)? },
        WORK_HOURS => Request::WorkHours(crate::work_hours::read_ask(bytes, &mut pos)?),
        DIRECTORY => Request::Directory(crate::directory::read_ask(bytes, &mut pos)?),
        MEETING_SERIES => Request::MeetingSeries(crate::series::read_series(bytes, &mut pos)?),
        MEETING_ANSWERS => Request::MeetingAnswers(crate::answers::read_answers(bytes, &mut pos)?),
        FREE_TIMES => Request::FreeTimes(crate::free_times::read_ask(bytes, &mut pos)?),
        ADMINISTER => Request::Administer(crate::administration::read_act(bytes, &mut pos)?),
        LINK_PREVIEWS => Request::LinkPreviews(crate::link_previews::read_ask(bytes, &mut pos)?),
        CALL_REPORT => Request::CallReport { call: read_u64(bytes, &mut pos)?, report: crate::call_report::read_report(bytes, &mut pos)? },
        APP_PACKAGE => Request::AppPackage(crate::app_update::read_part(bytes, &mut pos)?),
        SERVER_LOOK => Request::ServerLook(read_array(bytes, &mut pos)?),
        MAY_DO => Request::MayDo,
        DEVICE_CODE => Request::DeviceCode(crate::devices::read_code(bytes, &mut pos)?),
        GUEST_LINK_PLACE => Request::GuestLinkPlace { meeting: read_u64(bytes, &mut pos)? },
        MEETING_ROLES => {
            let meeting = read_u64(bytes, &mut pos)?;
            let act = crate::call_acts::read_act(bytes, &mut pos)?;
            if act != crate::call_acts::CallAct::Look && !act.is_about_roles() {
                return Err(CodecError::BadKind(MEETING_ROLES));
            }
            Request::MeetingRoles { meeting, act }
        }
        REPEAT => {
            let draft = crate::later::read_draft(bytes, &mut pos)?;
            Request::Repeat { draft, repeat: crate::later::read_repeat(bytes, &mut pos)? }
        }
        STICKERS => Request::Stickers(crate::stickers::read_ask(bytes, &mut pos)?),
        VENUES => Request::Venues(crate::venues::read_ask(bytes, &mut pos)?),
        TABS => {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            Request::Tabs { room, ask: crate::tabs::read_ask(bytes, &mut pos)? }
        }
        PICTURE => Request::Picture(crate::pictures::read_ask(bytes, &mut pos)?),
        MEETING_NOTES => {
            let [kind] = read_array(bytes, &mut pos)?;
            let meeting = read_u64(bytes, &mut pos)?;
            let version = read_u64(bytes, &mut pos)?;
            Request::MeetingNotes(match kind {
                1 => NotesAsk::Read { meeting, known: version },
                2 => NotesAsk::Save { meeting, version, text: read_string(bytes, &mut pos, 0, MAX_BODY)? },
                other => return Err(CodecError::BadKind(other)),
            })
        }
        MEETING_JOIN => Request::MeetingJoin { meeting: read_u64(bytes, &mut pos)? },
        GUEST_MEETING_SAVE => {
            let [kind] = read_array(bytes, &mut pos)?;
            let change = match kind {
                0 => GuestMeetingChange::Create(GuestMeetingDraft {
                    room: read_string(bytes, &mut pos, 1, MAX_NAME)?,
                    start_ms: read_u64(bytes, &mut pos)?,
                    duration: u16::from_be_bytes(read_array(bytes, &mut pos)?),
                    title: read_string(bytes, &mut pos, 1, crate::meeting::MAX_TITLE_BYTES)?,
                    agenda: read_string(bytes, &mut pos, 0, MAX_BODY)?,
                    host_name: read_string(bytes, &mut pos, 1, MAX_GUEST_NAME_BYTES)?,
                    expires_ms: read_u64(bytes, &mut pos)?,
                    lobby: read_bool(bytes, &mut pos)?,
                    confirm_direct: read_bool(bytes, &mut pos)?,
                }),
                1 => GuestMeetingChange::SetLobby {
                    meeting: read_u64(bytes, &mut pos)?,
                    revision: read_u64(bytes, &mut pos)?,
                    lobby: read_bool(bytes, &mut pos)?,
                    confirm_direct: read_bool(bytes, &mut pos)?,
                },
                other => return Err(CodecError::BadKind(other)),
            };
            Request::GuestMeetingSave { change }
        }
        GUEST_LINK_CLOSE => Request::GuestLinkClose { meeting: read_u64(bytes, &mut pos)?, revision: read_u64(bytes, &mut pos)? },
        GUEST_LOBBY_LIST => Request::GuestLobbyList { meeting: read_u64(bytes, &mut pos)? },
        GUEST_LOBBY_DECIDE => {
            let meeting = read_u64(bytes, &mut pos)?;
            let guest = read_u64(bytes, &mut pos)?;
            let revision = read_u64(bytes, &mut pos)?;
            let [decision] = read_array(bytes, &mut pos)?;
            let decision = GuestDecision::from_code(decision).ok_or(CodecError::BadKind(decision))?;
            Request::GuestLobbyDecide { meeting, guest, revision, decision }
        }
        DOWNLOAD => {
            let file = read_array::<16>(bytes, &mut pos)?;
            let offset = read_u64(bytes, &mut pos)?;
            let length = read_u32(bytes, &mut pos)?;
            if length == 0 || length as usize > MAX_CHUNK {
                return Err(CodecError::FieldLength);
            }
            Request::Download { file, offset, length }
        }
        _ => return Err(CodecError::BadKind(tag)),
    };
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, request))
}

/// `FieldLength` if `detail` is longer than `MAX_DETAIL` bytes.
pub fn encode_response(id: u32, response: &Response) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    match response {
        Response::Ok { cursor } => {
            out.push(128);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&cursor.to_be_bytes());
        }
        Response::Error { code, detail } => {
            out.push(129);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&code.to_be_bytes());
            write_str(&mut out, detail, 0, MAX_DETAIL)?;
        }
    }
    Ok(out)
}

/// As `decode_request`, for responses (`BadKind(tag)` for any tag that is not a response's).
pub fn decode_response(bytes: &[u8]) -> Result<(u32, Response), CodecError> {
    if bytes.is_empty() {
        return Err(CodecError::Truncated);
    }
    let tag = bytes[0];
    if !(128..=129).contains(&tag) {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos: usize = 1;
    let id = read_u32(bytes, &mut pos)?;
    let response = match tag {
        128 => {
            let cursor = read_u64(bytes, &mut pos)?;
            Response::Ok { cursor }
        }
        _ => {
            if pos + 2 > bytes.len() {
                return Err(CodecError::Truncated);
            }
            let code = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]);
            pos += 2;
            let detail = read_string(bytes, &mut pos, 0, MAX_DETAIL)?;
            Response::Error { code, detail }
        }
    };
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, response))
}

/// Encode the room-list frame that follows the `Ok` answering `ListRooms` request `id`. `FieldLength` if there are
/// more than `MAX_ROOMS` rooms, or a room is empty or longer than `message::MAX_NAME` bytes.
pub fn encode_rooms(id: u32, rooms: &[String]) -> Result<Vec<u8>, CodecError> {
    if rooms.len() > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![ROOMS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&(rooms.len() as u16).to_be_bytes());
    for room in rooms {
        write_str(&mut out, room, 1, MAX_NAME)?;
    }
    Ok(out)
}

/// Decode exactly one room-list frame: its request id and the rooms. Errors in the order the bytes are read: the tag
/// (`Truncated`, or `BadKind(tag)` for anything but `ROOMS_TAG`), the id, the count (`FieldLength` above `MAX_ROOMS`,
/// before any room is read), each room as a string field, then `TrailingBytes`.
pub fn decode_rooms(bytes: &[u8]) -> Result<(u32, Vec<String>), CodecError> {
    let Some(&tag) = bytes.first() else {
        return Err(CodecError::Truncated);
    };
    if tag != ROOMS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos: usize = 1;
    let id = read_u32(bytes, &mut pos)?;
    if pos + 2 > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let count = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
    pos += 2;
    if count > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    let mut rooms = Vec::with_capacity(count);
    for _ in 0..count {
        rooms.push(read_string(bytes, &mut pos, 1, MAX_NAME)?);
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, rooms))
}

/// Encode the hits frame that follows the `Ok` answering `Search` request `id` (task T320b). `FieldLength` if there are
/// more than `MAX_HITS` hits or a field is out of its range (room 1 to `message::MAX_NAME` bytes, author up to
/// `MAX_AUTHOR`, snippet up to `MAX_SNIPPET`).
pub fn encode_hits(id: u32, hits: &[SearchHit]) -> Result<Vec<u8>, CodecError> {
    if hits.len() > MAX_HITS {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![HITS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&(hits.len() as u16).to_be_bytes());
    for hit in hits {
        write_str(&mut out, &hit.room, 1, MAX_NAME)?;
        out.extend_from_slice(&hit.cursor.to_be_bytes());
        write_str(&mut out, &hit.author, 0, MAX_AUTHOR)?;
        write_str(&mut out, &hit.snippet, 0, MAX_SNIPPET)?;
    }
    Ok(out)
}

/// Decode exactly one hits frame: its request id and the hits. Errors in the order the bytes are read, as
/// `decode_rooms`: the tag (`BadKind` for anything but `HITS_TAG`), the id, the count (`FieldLength` above `MAX_HITS`),
/// each hit's fields, then `TrailingBytes`.
pub fn decode_hits(bytes: &[u8]) -> Result<(u32, Vec<SearchHit>), CodecError> {
    let Some(&tag) = bytes.first() else {
        return Err(CodecError::Truncated);
    };
    if tag != HITS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos: usize = 1;
    let id = read_u32(bytes, &mut pos)?;
    if pos + 2 > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let count = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
    pos += 2;
    if count > MAX_HITS {
        return Err(CodecError::FieldLength);
    }
    let mut hits = Vec::with_capacity(count);
    for _ in 0..count {
        let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
        let cursor = read_u64(bytes, &mut pos)?;
        let author = read_string(bytes, &mut pos, 0, MAX_AUTHOR)?;
        let snippet = read_string(bytes, &mut pos, 0, MAX_SNIPPET)?;
        hits.push(SearchHit { room, cursor, author, snippet });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, hits))
}

/// Encode the continued frame that follows the `Ok` answering `Continue` request `id` (task T352): the room the
/// conversation continues in. `FieldLength` if `room` is empty or longer than `message::MAX_NAME` bytes.
pub fn encode_continued(id: u32, room: &str) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![CONTINUED_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    write_str(&mut out, room, 1, MAX_NAME)?;
    Ok(out)
}

/// Decode exactly one continued frame: its request id and the room. Errors in the order the bytes are read: the tag
/// (`BadKind` for anything but `CONTINUED_TAG`), the id, the room as a string field, then `TrailingBytes`.
pub fn decode_continued(bytes: &[u8]) -> Result<(u32, String), CodecError> {
    let Some(&tag) = bytes.first() else {
        return Err(CodecError::Truncated);
    };
    if tag != CONTINUED_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos: usize = 1;
    let id = read_u32(bytes, &mut pos)?;
    let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, room))
}

/// The 16 bytes of the id frame answering `StorageUse` (task T332a): the bytes used and the quota.
pub fn storage_frame(used: u64, quota: u64) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&used.to_be_bytes());
    out[8..].copy_from_slice(&quota.to_be_bytes());
    out
}

/// The bytes used and the quota from the id frame answering `StorageUse` (task T332a).
pub fn storage_of(frame: &[u8; 16]) -> (u64, u64) {
    let mut used = [0u8; 8];
    let mut quota = [0u8; 8];
    used.copy_from_slice(&frame[..8]);
    quota.copy_from_slice(&frame[8..]);
    (u64::from_be_bytes(used), u64::from_be_bytes(quota))
}

/// One file the files frame lists (task T331a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedFile {
    pub file: [u8; 16],
    pub room: String,
    /// The cursor of the message that carries it.
    pub cursor: u64,
    /// Who uploaded it (an imported file names the archive owner); may be empty.
    pub uploader: String,
    pub name: String,
    pub size: u64,
    pub image: Option<(u32, u32)>,
}

/// Encode the files frame that follows the `Ok` answering `ListFiles` request `id` (task T331a).
pub fn encode_files(id: u32, files: &[ListedFile]) -> Result<Vec<u8>, CodecError> {
    if files.len() > MAX_LISTED_FILES {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![FILES_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&(files.len() as u16).to_be_bytes());
    for file in files {
        out.extend_from_slice(&file.file);
        write_str(&mut out, &file.room, 1, MAX_NAME)?;
        out.extend_from_slice(&file.cursor.to_be_bytes());
        write_str(&mut out, &file.uploader, 0, MAX_AUTHOR)?;
        write_str(&mut out, &file.name, 1, MAX_FILE_NAME)?;
        out.extend_from_slice(&file.size.to_be_bytes());
        match file.image {
            None => out.push(0),
            Some((width, height)) => {
                out.push(1);
                out.extend_from_slice(&width.to_be_bytes());
                out.extend_from_slice(&height.to_be_bytes());
            }
        }
    }
    Ok(out)
}

/// Decode exactly one files frame: its request id and the files. Errors in the order the bytes are read, as
/// `decode_hits`.
pub fn decode_files(bytes: &[u8]) -> Result<(u32, Vec<ListedFile>), CodecError> {
    let Some(&tag) = bytes.first() else {
        return Err(CodecError::Truncated);
    };
    if tag != FILES_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos: usize = 1;
    let id = read_u32(bytes, &mut pos)?;
    let [high, low] = read_array::<2>(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes([high, low]));
    if count > MAX_LISTED_FILES {
        return Err(CodecError::FieldLength);
    }
    let mut files = Vec::with_capacity(count);
    for _ in 0..count {
        let file = read_array::<16>(bytes, &mut pos)?;
        let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
        let cursor = read_u64(bytes, &mut pos)?;
        let uploader = read_string(bytes, &mut pos, 0, MAX_AUTHOR)?;
        let name = read_string(bytes, &mut pos, 1, MAX_FILE_NAME)?;
        let size = read_u64(bytes, &mut pos)?;
        let image = match read_array::<1>(bytes, &mut pos)? {
            [0] => None,
            [1] => {
                let width = read_u32(bytes, &mut pos)?;
                let height = read_u32(bytes, &mut pos)?;
                Some((width, height))
            }
            [other] => return Err(CodecError::BadKind(other)),
        };
        files.push(ListedFile { file, room, cursor, uploader, name, size, image });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, files))
}

/// Encode the id frame that follows the `Ok` answering `UploadBegin` or `UploadFinish` request `id` (task T330b): the
/// new upload's id, or the finished file's.
pub fn encode_id(id: u32, value: &[u8; 16]) -> Vec<u8> {
    let mut out = vec![ID_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(value);
    out
}

/// Decode exactly one id frame: its request id and the value. `BadKind` for any tag but `ID_TAG`, `Truncated`, then
/// `TrailingBytes`.
pub fn decode_id(bytes: &[u8]) -> Result<(u32, [u8; 16]), CodecError> {
    let Some(&tag) = bytes.first() else {
        return Err(CodecError::Truncated);
    };
    if tag != ID_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos: usize = 1;
    let id = read_u32(bytes, &mut pos)?;
    let value = read_array::<16>(bytes, &mut pos)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, value))
}

/// Encode the bytes frame that follows the `Ok` answering `Download` request `id` (task T330d). `FieldLength` for more
/// than `MAX_CHUNK` bytes.
pub fn encode_bytes(id: u32, bytes: &[u8]) -> Result<Vec<u8>, CodecError> {
    if bytes.len() > MAX_CHUNK {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![BYTES_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(out)
}

/// Decode exactly one bytes frame: its request id and the bytes. `BadKind` for any tag but `BYTES_TAG`, `FieldLength`
/// for a count over `MAX_CHUNK`, `Truncated`, then `TrailingBytes`.
pub fn decode_bytes(bytes: &[u8]) -> Result<(u32, Vec<u8>), CodecError> {
    let Some(&tag) = bytes.first() else {
        return Err(CodecError::Truncated);
    };
    if tag != BYTES_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos: usize = 1;
    let id = read_u32(bytes, &mut pos)?;
    let count = read_u32(bytes, &mut pos)? as usize;
    if count > MAX_CHUNK {
        return Err(CodecError::FieldLength);
    }
    let end = pos.checked_add(count).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
    let data = bytes[pos..end].to_vec();
    if end != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, data))
}

/// `count` bytes (1 to `max`) at `pos`: `FieldLength` for a count out of range, `Truncated` when the bytes run out.
fn read_counted(bytes: &[u8], pos: &mut usize, count: usize, max: usize) -> Result<Vec<u8>, CodecError> {
    if count == 0 || count > max {
        return Err(CodecError::FieldLength);
    }
    let end = pos.checked_add(count).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
    let out = bytes[*pos..end].to_vec();
    *pos = end;
    Ok(out)
}

/// Encode the answer frame that follows the `Ok` answering `CallOffer` request `id` (task T360b6): the media server's
/// SDP answer. `FieldLength` when it is empty or longer than `MAX_SDP`.
pub fn encode_answer(id: u32, answer: &str) -> Result<Vec<u8>, CodecError> {
    if answer.is_empty() || answer.len() > MAX_SDP {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![ANSWER_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&(answer.len() as u32).to_be_bytes());
    out.extend_from_slice(answer.as_bytes());
    Ok(out)
}

/// Decode exactly one answer frame: its request id and the SDP answer. `BadKind` for any tag but `ANSWER_TAG`,
/// `FieldLength`, `Truncated`, `BadUtf8`, then `TrailingBytes`.
pub fn decode_answer(bytes: &[u8]) -> Result<(u32, String), CodecError> {
    let Some(&tag) = bytes.first() else {
        return Err(CodecError::Truncated);
    };
    if tag != ANSWER_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos: usize = 1;
    let id = read_u32(bytes, &mut pos)?;
    let length = read_u32(bytes, &mut pos)? as usize;
    let answer = String::from_utf8(read_counted(bytes, &mut pos, length, MAX_SDP)?).map_err(|_| CodecError::BadUtf8)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, answer))
}

/// Encode the media frame that follows the `Ok` answering `CallStart` or `CallJoin` request `id` (task T360b2): the
/// media server's `address` and the `credential`. `FieldLength` when either is empty or too long.
pub fn encode_media(id: u32, address: &str, credential: &[u8]) -> Result<Vec<u8>, CodecError> {
    if credential.is_empty() || credential.len() > MAX_CREDENTIAL {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![MEDIA_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    write_str(&mut out, address, 1, MAX_MEDIA_ADDRESS)?;
    out.extend_from_slice(&(credential.len() as u16).to_be_bytes());
    out.extend_from_slice(credential);
    Ok(out)
}

/// Decode exactly one media frame: its request id, the media server's address and the credential. `BadKind` for any
/// tag but `MEDIA_TAG`, `FieldLength` for an empty or too long field, `Truncated`, then `TrailingBytes`.
pub fn decode_media(bytes: &[u8]) -> Result<(u32, String, Vec<u8>), CodecError> {
    let Some(&tag) = bytes.first() else {
        return Err(CodecError::Truncated);
    };
    if tag != MEDIA_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos: usize = 1;
    let id = read_u32(bytes, &mut pos)?;
    let address = read_string(bytes, &mut pos, 1, MAX_MEDIA_ADDRESS)?;
    let [high, low] = read_array::<2>(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes([high, low]));
    if count == 0 || count > MAX_CREDENTIAL {
        return Err(CodecError::FieldLength);
    }
    let end = pos.checked_add(count).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
    let credential = bytes[pos..end].to_vec();
    if end != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, address, credential))
}

/// Encode one bounded page of current saved messages (task T343). Rows are strictly ordered so pagination advances.
pub fn encode_saved(id: u32, page: &SavedPage) -> Result<Vec<u8>, CodecError> {
    check_saved_page(page)?;
    let mut out = vec![SAVED_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(page.more));
    out.push(page.messages.len() as u8);
    for message in &page.messages {
        write_str(&mut out, &message.room, 1, MAX_NAME)?;
        out.extend_from_slice(&message.cursor.to_be_bytes());
        write_str(&mut out, &message.author, 1, MAX_AUTHOR)?;
        write_str(&mut out, &message.html, 0, crate::push::MAX_HTML)?;
        out.push(u8::from(message.edited));
    }
    if out.len() > crate::frame::MAX_FRAME {
        return Err(CodecError::FieldLength);
    }
    Ok(out)
}

/// Decode exactly one saved-message page, refusing malformed booleans, ordering, counts and trailing bytes.
pub fn decode_saved(bytes: &[u8]) -> Result<(u32, SavedPage), CodecError> {
    let Some(&tag) = bytes.first() else { return Err(CodecError::Truncated) };
    if tag != SAVED_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos = 1;
    let id = read_u32(bytes, &mut pos)?;
    let more = read_bool(bytes, &mut pos)?;
    let [count] = read_array::<1>(bytes, &mut pos)?;
    let count = usize::from(count);
    if count > MAX_SAVED_PAGE || bytes.len() > crate::frame::MAX_FRAME {
        return Err(CodecError::FieldLength);
    }
    let mut messages = Vec::with_capacity(count);
    for _ in 0..count {
        let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
        let cursor = read_u64(bytes, &mut pos)?;
        let author = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
        let html = read_string(bytes, &mut pos, 0, crate::push::MAX_HTML)?;
        let edited = read_bool(bytes, &mut pos)?;
        messages.push(SavedMessage { room, cursor, author, html, edited });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    let page = SavedPage { messages, more };
    check_saved_page(&page)?;
    Ok((id, page))
}

pub(crate) fn read_bool(bytes: &[u8], pos: &mut usize) -> Result<bool, CodecError> {
    match read_array::<1>(bytes, pos)? {
        [0] => Ok(false),
        [1] => Ok(true),
        [other] => Err(CodecError::BadKind(other)),
    }
}

fn check_saved_page(page: &SavedPage) -> Result<(), CodecError> {
    if page.messages.len() > MAX_SAVED_PAGE
        || (page.more && page.messages.is_empty())
        || page.messages.iter().any(|message| message.cursor == 0)
        || page.messages.windows(2).any(|pair| (pair[0].room.as_str(), pair[0].cursor) >= (pair[1].room.as_str(), pair[1].cursor))
    {
        return Err(CodecError::FieldLength);
    }
    Ok(())
}

#[cfg(test)]
mod continue_tests {
    use super::*;

    #[test]
    fn continue_and_its_frame_refuse_partial_trailing_and_empty_rooms() -> Result<(), CodecError> {
        let request = Request::Continue { archive: "old-team".into() };
        let bytes = encode_request(9, &request)?;
        assert_eq!(decode_request(&bytes)?, (9, request));
        let frame = encode_continued(9, "old-team-2")?;
        assert_eq!(decode_continued(&frame)?, (9, "old-team-2".to_owned()));
        for whole in [&bytes, &frame] {
            for end in 0..whole.len() {
                assert!(decode_request(&whole[..end]).is_err() && decode_continued(&whole[..end]).is_err());
            }
        }
        let mut trailing = frame;
        trailing.push(0);
        assert_eq!(decode_continued(&trailing), Err(CodecError::TrailingBytes));
        assert!(encode_request(9, &Request::Continue { archive: String::new() }).is_err());
        assert!(encode_continued(9, "").is_err());
        Ok(())
    }
}

#[cfg(test)]
mod room_settings_tests {
    use super::*;
    use crate::room_settings::RoomSetting;

    #[test]
    fn room_setting_requests_round_trip_and_refuse_unknown_settings_booleans_cuts_and_extra_bytes() -> Result<(), CodecError> {
        for setting in [RoomSetting::Pinned, RoomSetting::Muted, RoomSetting::Hidden, RoomSetting::MentionsOnly] {
            for on in [false, true] {
                let request = Request::SetRoomSetting { room: "room".into(), setting, on };
                let bytes = encode_request(5, &request)?;
                assert_eq!(decode_request(&bytes)?, (5, request));
                for end in 0..bytes.len() {
                    assert!(decode_request(&bytes[..end]).is_err());
                }
                let mut trailing = bytes.clone();
                trailing.push(0);
                assert_eq!(decode_request(&trailing), Err(CodecError::TrailingBytes));
                let mut bad = bytes.clone();
                let last = bad.len() - 1;
                bad[last] = 2;
                assert_eq!(decode_request(&bad), Err(CodecError::BadKind(2)));
                bad[last] = u8::from(on);
                bad[last - 1] = 5;
                assert_eq!(decode_request(&bad), Err(CodecError::BadKind(5)));
            }
        }
        assert!(encode_request(5, &Request::SetRoomSetting { room: String::new(), setting: RoomSetting::Muted, on: true }).is_err());
        // The enrollment and sign-in openings keep their own tags: the chat decoder never takes one for a request.
        for tag in 32u8..=40 {
            assert_eq!(decode_request(&[tag, 0, 0, 0, 1]), Err(CodecError::BadKind(tag)));
        }
        let list = encode_request(6, &Request::ListRoomSettings)?;
        assert_eq!(decode_request(&list)?, (6, Request::ListRoomSettings));
        let mut trailing = list;
        trailing.push(0);
        assert_eq!(decode_request(&trailing), Err(CodecError::TrailingBytes));
        Ok(())
    }
}

#[cfg(test)]
mod read_state_tests {
    use super::*;

    #[test]
    fn current_request_refuses_partial_trailing_and_empty_room_fields() -> Result<(), CodecError> {
        let request = Request::Current { room: "room".into() };
        let bytes = encode_request(22, &request)?;
        assert_eq!(decode_request(&bytes)?, (22, request));
        for end in 0..bytes.len() {
            assert!(decode_request(&bytes[..end]).is_err());
        }
        let mut trailing = bytes;
        trailing.push(0);
        assert_eq!(decode_request(&trailing), Err(CodecError::TrailingBytes));
        assert!(encode_request(22, &Request::Current { room: String::new() }).is_err());
        Ok(())
    }

    #[test]
    fn window_request_refuses_partial_trailing_and_unknown_fields() -> Result<(), CodecError> {
        for from in [WindowFrom::Newest, WindowFrom::Oldest, WindowFrom::Around(7)] {
            let request = Request::Window { room: "room".into(), after: 3, before: u64::MAX, from };
            let bytes = encode_request(23, &request)?;
            assert_eq!(decode_request(&bytes)?, (23, request));
            for end in 0..bytes.len() {
                assert!(decode_request(&bytes[..end]).is_err());
            }
            let mut trailing = bytes;
            trailing.push(0);
            assert_eq!(decode_request(&trailing), Err(CodecError::TrailingBytes));
        }
        let mut unknown = encode_request(23, &Request::Window { room: "room".into(), after: 0, before: 9, from: WindowFrom::Oldest })?;
        if let Some(last) = unknown.last_mut() {
            *last = 3;
        }
        assert_eq!(decode_request(&unknown), Err(CodecError::BadKind(3)));
        Ok(())
    }

    #[test]
    fn mark_unread_accepts_default_and_full_cursor_but_rejects_partial_or_extra_fields() -> Result<(), CodecError> {
        for target in [0, 1, u64::MAX] {
            let request = Request::MarkUnread { room: "room".into(), target };
            let bytes = encode_request(17, &request)?;
            assert_eq!(bytes[0], 29);
            assert_eq!(decode_request(&bytes)?, (17, request));
            for end in 0..bytes.len() {
                assert!(decode_request(&bytes[..end]).is_err());
            }
            let mut trailing = bytes.clone();
            trailing.push(0);
            assert_eq!(decode_request(&trailing), Err(CodecError::TrailingBytes));
            let mut empty_room = bytes;
            empty_room[5..7].copy_from_slice(&0u16.to_be_bytes());
            assert_eq!(decode_request(&empty_room), Err(CodecError::FieldLength));
        }
        assert!(encode_request(17, &Request::MarkUnread { room: String::new(), target: 0 }).is_err());
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod pins_saved_tests {
    use super::*;

    fn message(cursor: u64, html: &str) -> SavedMessage {
        SavedMessage { room: "room".into(), cursor, author: "author".into(), html: html.into(), edited: false }
    }

    #[test]
    fn pin_and_save_requests_refuse_malformed_booleans_and_continuations() {
        for (tag, request) in [
            (PIN, Request::Pin { room: "room".into(), target: 4, on: true }),
            (SAVE_MESSAGE, Request::SaveMessage { room: "room".into(), target: 4, on: false }),
        ] {
            let mut bytes = encode_request(7, &request).unwrap();
            assert_eq!(bytes[0], tag);
            assert_eq!(decode_request(&bytes).unwrap(), (7, request));
            let last = bytes.len() - 1;
            bytes[last] = 2;
            assert_eq!(decode_request(&bytes), Err(CodecError::BadKind(2)));
        }
        for (after_room, after_cursor) in [(String::new(), 0), ("room".into(), 4)] {
            let request = Request::ListSaved { after_room, after_cursor };
            assert_eq!(decode_request(&encode_request(8, &request).unwrap()).unwrap(), (8, request));
        }
        for tag in [0, 7, 13, 63, 138, 255] {
            assert_eq!(decode_request(&[tag]), Err(CodecError::BadKind(tag)));
        }
        assert_eq!(decode_request(&[GUEST_MEETING_SAVE]), Err(CodecError::Truncated));
        assert!(encode_request(8, &Request::ListSaved { after_room: String::new(), after_cursor: 4 }).is_err());
        assert!(encode_request(8, &Request::ListSaved { after_room: "room".into(), after_cursor: 0 }).is_err());
        let mut bytes = encode_request(8, &Request::ListSaved { after_room: String::new(), after_cursor: 0 }).unwrap();
        let last = bytes.len() - 1;
        bytes[last] = 4;
        assert_eq!(decode_request(&bytes), Err(CodecError::FieldLength));
    }

    #[test]
    fn a_maximum_saved_page_fits_one_frame_with_full_bodies() {
        let messages = (1..=MAX_SAVED_PAGE)
            .map(|cursor| SavedMessage {
                room: "r".repeat(MAX_NAME),
                cursor: cursor as u64,
                author: "a".repeat(MAX_AUTHOR),
                html: "x".repeat(crate::push::MAX_HTML),
                edited: true,
            })
            .collect();
        let page = SavedPage { messages, more: true };
        let bytes = encode_saved(19, &page).unwrap();
        assert!(bytes.len() <= crate::frame::MAX_FRAME);
        assert!(crate::frame::encode(&bytes).is_ok());
        assert_eq!(decode_saved(&bytes).unwrap(), (19, page));
    }

    #[test]
    fn saved_pages_accept_empty_bodies_and_refuse_bad_rows_counts_and_trailing_bytes() {
        let page = SavedPage { messages: vec![message(1, "")], more: false };
        let bytes = encode_saved(2, &page).unwrap();
        assert_eq!(decode_saved(&bytes).unwrap(), (2, page));
        for end in 0..bytes.len() {
            assert!(decode_saved(&bytes[..end]).is_err());
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(decode_saved(&trailing), Err(CodecError::TrailingBytes));
        let mut bad_more = bytes.clone();
        bad_more[5] = 2;
        assert_eq!(decode_saved(&bad_more), Err(CodecError::BadKind(2)));
        let mut bad_count = bytes.clone();
        bad_count[6] = (MAX_SAVED_PAGE + 1) as u8;
        assert_eq!(decode_saved(&bad_count), Err(CodecError::FieldLength));
        let mut bad_edited = bytes.clone();
        let last = bad_edited.len() - 1;
        bad_edited[last] = 2;
        assert_eq!(decode_saved(&bad_edited), Err(CodecError::BadKind(2)));
        let mut duplicate = bytes.clone();
        duplicate[6] = 2;
        duplicate.extend_from_slice(&bytes[7..]);
        assert_eq!(decode_saved(&duplicate), Err(CodecError::FieldLength));
        assert!(encode_saved(2, &SavedPage { messages: Vec::new(), more: true }).is_err());
        assert!(encode_saved(2, &SavedPage { messages: vec![message(0, "x")], more: false }).is_err());
    }
}
