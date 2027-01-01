//! Room for more features (task T443). The handshake's `u32` of features is full: its last bit, `request::FEATURE_MORE`,
//! says that this side has a second set, which one request then settles.
//!
//! Owns: the features of that set. A new feature goes here. Used by the server's connection, which grants what both sides
//! know, and by the client's session, which asks for them.
//!
//! Wire: request `MoreFeatures` (`request::MORE_FEATURES`, tag 72), only after a handshake that agreed to `FEATURE_MORE`:
//! `u64 features`, everything the client knows; answered `Ok { cursor }` with those of them the server knows too. They hold
//! from that answer on, for this connection. A bit neither side has a name for is not granted.

/// Being told of a room's messages only when they mention the person: `room_settings::RoomSetting::MentionsOnly`.
pub const MENTIONS_ONLY: u64 = 1;

/// A person's own sections of their room list: `sections` (task T447).
pub const SECTIONS: u64 = 2;

/// A person's own devices: `devices` (task T469).
pub const DEVICES: u64 = 4;

/// The earlier versions of an edited message: `versions` (task T479).
pub const VERSIONS: u64 = 8;

/// The calls a person had or missed: `call_history` (task T480).
pub const CALL_HISTORY: u64 = 16;

/// Who is there, and what a person says of themself: `presence` (task T481).
pub const PRESENCE: u64 = 32;

/// Who is writing a message in a room: `writing` (task T483).
pub const WRITING: u64 = 64;

/// Who has read how far in a room: `receipts` (task T485).
pub const RECEIPTS: u64 = 128;

/// Messages reported to the moderators: `reports` (task T486).
pub const REPORTS: u64 = 256;

/// Messages the server sends later: `later` (task T487).
pub const LATER: u64 = 512;

/// Polls in a room: `polls` (task T488).
pub const POLLS: u64 = 1024;

/// Search page after page: `find` (task T492).
pub const FIND: u64 = 2048;
/// The files of all rooms page after page: `file_pages` (task T493).
pub const FILE_PAGES: u64 = 4096;

/// A moderator looks into rooms they are not in: `look_into` (task T495).
pub const LOOK_INTO: u64 = 8192;

/// The presence frame says who has not signed in yet: `presence::State::NotYet` (task T497).
pub const NOT_YET: u64 = 16384;

/// Feedback about the app: `feedback` (task T506). A server grants it only when it has somewhere to send feedback.
pub const FEEDBACK: u64 = 32768;

/// Archiving a room and restoring it, and which rooms are archived: `room_details::Detail::Archived` (task T509).
pub const ARCHIVING: u64 = 65536;

/// Raised hands, reactions, muting everybody else and the spotlight in a call: `call_acts` (task T510).
pub const CALL_ACTS: u64 = 131_072;

/// Who is out of office, in the presence frame and set by a person: `presence::Absence` (task T513).
pub const ABSENCE: u64 = 262_144;

/// Named groups of people that a message can mention: `people_groups` (task T520).
pub const GROUPS: u64 = 524_288;

/// Who can write in a room, and setting it: `posting` (task T521).
pub const POSTING: u64 = 1_048_576;

/// Teams and their channels: `teams` (task T533).
pub const TEAMS: u64 = 2_097_152;

/// Single members who can post where only admins may: `members::MemberChange::AllowPosts`, `posting::encode_posters` (task
/// T540).
pub const POSTERS: u64 = 4_194_304;

/// Channels shared by several teams: `teams::TeamAsk::Share`, `teams::encode_shared` (task T539).
pub const SHARED: u64 = 8_388_608;

/// The library of each room, folders and documents with versions: `library` (task T541).
pub const LIBRARIES: u64 = 16_777_216;

/// Messages that service accounts suggest to a person: `suggestions` (task T553).
pub const SUGGESTIONS: u64 = 67_108_864;

/// A service may read rooms it is not in, so the app says so under their members (task T554). A server grants it only while
/// that is so.
pub const SERVICE_LOOKS: u64 = 134_217_728;

/// A new team can start with the channels of another: `teams::TeamAsk::CreateLike` (task T556).
pub const LIKE_TEAMS: u64 = 268_435_456;

/// Who came to a meeting, and when: `attendance` (task T557).
pub const ATTENDANCE: u64 = 536_870_912;

/// The notes of a meeting, which its room writes together: `meeting_notes` (task T558).
pub const MEETING_NOTES: u64 = 1_073_741_824;
/// When people work: `work_hours` (task T559).
pub const WORK_HOURS: u64 = 2_147_483_648;
/// The people of the server with their details, and who reports to whom: `directory` (task T560).
pub const DIRECTORY: u64 = 4_294_967_296;
/// The pictures people give of themselves: `pictures` (task T561).
pub const PICTURES: u64 = 8_589_934_592;
/// Messages the server sends again and again: `later::Repeat` (task T563).
pub const REPEATS: u64 = 17_179_869_184;
/// Who may speak, show a camera and share a screen in a call: `call_roles` (task T565).
pub const CALL_ROLES: u64 = 34_359_738_368;
/// Those of a meeting, chosen before it begins: `call_roles` (task T566).
pub const MEETING_ROLES: u64 = 68_719_476_736;
/// Meetings that repeat: `series` (task T569).
pub const MEETING_SERIES: u64 = 137_438_953_472;
/// Whether people come to a meeting: `answers` (task T570).
pub const MEETING_ANSWERS: u64 = 274_877_906_944;

/// When the people of a room are taken, to find a time for a meeting: `free_times` (task T571).
pub const FREE_TIMES: u64 = 549_755_813_888;

/// An administrator looks after the people of the server: `administration` (task T572). Only they are granted it.
pub const ADMINISTRATION: u64 = 1_099_511_627_776;

/// What is behind the links in messages: `link_previews` (task T579). A server grants it only when its operator lists sites.
pub const LINK_PREVIEWS: u64 = 2_199_023_255_552;

/// How the sound of a call was for a person: `call_report` (task T580).
pub const CALL_REPORTS: u64 = 4_398_046_511_104;

/// The server hands out newer versions of the app itself: `app_update::PackagePart` (task T598).
pub const APP_PACKAGES: u64 = 8_796_093_022_208;

/// A person gets an invitation for another device of theirs: `devices::AuthenticatorCode` (task T630).
pub const DEVICE_CODES: u64 = 17_592_186_044_416;

/// The names of the guests in a call: `push::Push::CallGuests` (task T370k2).
pub const CALL_GUESTS: u64 = 35_184_372_088_832;

/// The server has an entrance for guests, and says where a link leads: `guest::GuestReply::Place` (task T370r).
pub const GUEST_LINKS: u64 = 70_368_744_177_664;

/// How long a room keeps its messages, and an administrator says so: `keeping` (task T639).
pub const KEEPING: u64 = 140_737_488_355_328;

/// The server's stickers, `stickers` (task T641).
pub const STICKERS: u64 = 281_474_976_710_656;

/// Reactions with any emoji, not only the six with a name, `reaction` (task T643).
pub const ANY_REACTION: u64 = 562_949_953_421_312;

/// The tabs of a room, `tabs` (task T645).
pub const TABS: u64 = 1_125_899_906_842_624;

/// A series of meetings that goes on differently from one of them on: `series::SeriesAct::Plan` (task T646).
pub const SERIES_PLANS: u64 = 2_251_799_813_685_248;
/// Another time that somebody proposes for a meeting: `answers::AnswerAct::Propose`, `Proposed` and `ProposedBetween` (task T647),
/// together with `MEETING_ANSWERS`.
pub const PROPOSED_TIMES: u64 = 4_503_599_627_370_496;
/// Places to meet, and which meetings have one, `venues` (task T648).
pub const VENUES: u64 = 9_007_199_254_740_992;
/// A call on hold: `call_acts::CallAct::Hold`, and who has it on hold (task T649). Ringing somebody into a call:
/// `CallAct::Ring`, `Push::CallRung`, and who is rung (task T650). Together with `CALL_ROLES`.
pub const CALL_HOLD: u64 = 18_014_398_509_481_984;
/// Small groups in a call (`call_groups`, task T652): `CallAct::Split`, `CallAct::Place`, and who is in which. Together with
/// `CALL_HOLD`.
pub const CALL_GROUPS: u64 = 36_028_797_018_963_968;
/// The organization's name, theme and colors, as its server has them: `server_look` (task T653).
pub const SERVER_LOOK: u64 = 72_057_594_037_927_936;
/// What the organization lets its people do: `rules` (task T656).
pub const RULES: u64 = 144_115_188_075_855_872;
/// Groups of people, made and changed by an administrator: `people_groups::GroupAct` (task T657).
pub const GROUP_CHANGES: u64 = 288_230_376_151_711_744;

/// Every feature of the second set this build knows.
pub const ALL: u64 = MENTIONS_ONLY
    | SECTIONS
    | DEVICES
    | VERSIONS
    | CALL_HISTORY
    | PRESENCE
    | WRITING
    | RECEIPTS
    | REPORTS
    | LATER
    | POLLS
    | FIND
    | FILE_PAGES
    | LOOK_INTO
    | NOT_YET
    | FEEDBACK
    | ARCHIVING
    | CALL_ACTS
    | ABSENCE
    | GROUPS
    | POSTING
    | TEAMS
    | POSTERS
    | SHARED
    | LIBRARIES
    | SUGGESTIONS
    | SERVICE_LOOKS
    | LIKE_TEAMS
    | ATTENDANCE
    | MEETING_NOTES
    | WORK_HOURS
    | DIRECTORY
    | PICTURES
    | REPEATS
    | CALL_ROLES
    | MEETING_ROLES
    | MEETING_SERIES
    | MEETING_ANSWERS
    | FREE_TIMES
    | ADMINISTRATION
    | LINK_PREVIEWS
    | CALL_REPORTS
    | APP_PACKAGES
    | DEVICE_CODES
    | CALL_GUESTS
    | GUEST_LINKS
    | KEEPING
    | STICKERS
    | ANY_REACTION
    | TABS
    | SERIES_PLANS
    | PROPOSED_TIMES
    | VENUES
    | CALL_HOLD
    | CALL_GROUPS
    | SERVER_LOOK
    | RULES
    | GROUP_CHANGES;
