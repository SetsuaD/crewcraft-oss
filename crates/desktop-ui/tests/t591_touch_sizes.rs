//! T591: at a phone's size everything that is tapped is at least 44 points high, on every page and in every dialog that
//! a phone can open.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::{BTreeSet, VecDeque};

use crewcraft_client_core::room_view::{PinnedMessage, Shown};
use crewcraft_client_core::timeline::Line;
use crewcraft_client_core::venues::{Venue, VenueAnswer, VenueAsk};
use crewcraft_client_core::work_hours::AllHours;
use crewcraft_desktop_ui::appearance::{Appearance, Choice};
use crewcraft_desktop_ui::quiet::QuietTimes;
use crewcraft_desktop_ui::{Clock, FileChip, TOUCH_TARGET, Update, Window, fonts};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_proto::presence::{Choice::Automatic, Presence, Shown as Own, State};
use crewcraft_proto::request::ListedFile;
use crewcraft_ui_model::DeviceChoice;
use crewcraft_ui_model::guest::GuestUpdate;
use egui::accesskit::Role;
use egui::{Color32, ColorImage, GlyphBitmap, GlyphRasterizer, Key, Modifiers, RasterizedGlyph, Vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, Node};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "plans";
const COMMANDS: &str = "Ctrl+K";
const DEPTH: usize = 3;
const DAY: u64 = 24 * 60 * 60 * 1000;
const NOW: u64 = 1_795_564_800_000;
const MONDAY: u64 = 1_795_392_000_000;

fn meeting(id: u64, audience: Audience) -> Meeting {
    let (start_ms, state) = (NOW + id * 60 * 60 * 1000, MeetingState::Scheduled);
    Meeting {
        id,
        room: ROOM.into(),
        version: 1,
        owner: ME.into(),
        audience,
        start_ms,
        duration: 30,
        title: format!("Meeting {id}"),
        agenda: String::new(),
        state,
    }
}

fn settle(h: &mut Harness<'_, Window>) {
    h.run_steps(4);
}

/// A phone at which the server offers everything there is.
fn phone() -> Harness<'static, Window> {
    let mut window = Window::new();
    window.offer_colors(Appearance::default(), Choice::default());
    window.set_clock(Clock { now_ms: || NOW, offset_seconds: |_| 0 });
    window.set_quiet_times(QuietTimes::default());
    window.set_sound_choice(DeviceChoice::default());
    window.offer_about("2026.12.31".into(), Box::new(|_| None));
    window.offer_voice();
    let mut h = Harness::builder()
        .with_size([390.0, 760.0])
        .with_context_setup(|ctx| {
            ctx.set_fonts(fonts());
            // Stands in for the device's emoji font (T642).
            ctx.add_glyph_rasterizer(GlyphRasterizer::new("squares", |asked| {
                let size = asked.font_size_px as usize;
                let image = ColorImage::filled([size, size], Color32::GOLD);
                Some(RasterizedGlyph { bitmap: GlyphBitmap { image, offset_px: Vec2::ZERO, is_color: true }, advance_px: asked.font_size_px })
            }));
        })
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    let line = |cursor, author: &str, html: &str| Shown::Line(Line { cursor, author: author.into(), html: html.into(), edited: false });
    let own = Own { state: State::Available, text: String::new(), until_ms: 0 };
    let on = [
        Update::Enrolled { server: "chat.example.org:7443".into() },
        Update::QuotesOffered(true),
        Update::ForwardOffered(true),
        Update::MentionsOffered(true),
        Update::MentionsOnlyOffered(true),
        Update::FilePagesOffered(true),
        Update::LookIntoOffered(true),
        Update::TeamsLike(true),
        Update::AdministrationOffered(true),
        Update::LookOffered(true),
        Update::RulesOffered(true),
        Update::GroupChangesOffered(true),
        Update::FindOffered(true),
        Update::NotesOffered(true),
        Update::MeetingRolesOffered(true),
        Update::SeriesOffered(true),
        Update::FreeTimesOffered(true),
        Update::AnswersOffered(true),
        Update::ProposedTimesOffered(true),
        Update::VenuesOffered(true),
        Update::AttendanceOffered(true),
        Update::CallHistoryOffered(true),
        Update::VersionsOffered(true),
        Update::OwnDevicesOffered(true),
        Update::PresenceOffered(true),
        Update::WritingOffered(true),
        Update::AbsencesOffered(true),
        Update::WorkHoursOffered(true),
        Update::WorkHours(AllHours { own: None, people: vec![] }),
        Update::DirectoryOffered(true),
        Update::PicturesOffered(true),
        Update::PollsOffered(true),
        Update::FeedbackOffered(true),
        Update::SignedIn { email: ME.into(), rooms: vec![ROOM.into(), "general".into()] },
        Update::Presence(Some(Presence { choice: Automatic, own, people: vec![], absence: None, absent: vec![] })),
        Update::RoomDetails { offered: true, details: [(ROOM.to_owned(), ("Plans".to_owned(), "What we do".to_owned()))].into_iter().collect() },
        Update::Snapshot { room: ROOM.into(), shown: vec![line(1, BO, "<p>First words</p>"), line(2, ME, "<p>Last words</p>")] },
        Update::Attachments { room: ROOM.into(), files: vec![(1, vec![FileChip { file: [1; 16], name: "plan.pdf".into(), size: 4_200 }])] },
        Update::MembersOffered(true),
        Update::GuestLobby(GuestUpdate::Available(true)),
        Update::Pin {
            room: ROOM.into(),
            pinned: Some(PinnedMessage { target: 1, author: BO.into(), html: "<p>Read this</p>".into(), edited: false }),
        },
        Update::Files {
            files: vec![ListedFile {
                file: [3; 16],
                room: ROOM.into(),
                cursor: 1,
                uploader: BO.into(),
                name: "list.pdf".into(),
                size: 77,
                image: None,
            }],
        },
        Update::LaterOffered(true),
        Update::ReportsOffered(true),
        Update::ReceiptsOffered(true),
        Update::MarksOffered(true),
        Update::Uploaded { room: ROOM.into(), file: FileChip { file: [2; 16], name: "sketch.pdf".into(), size: 900 } },
        Update::Members {
            room: ROOM.into(),
            members: Members {
                mine: MemberRole::Owner,
                changes: Changes::Any,
                more: false,
                people: vec![(ME.into(), MemberRole::Owner), (BO.into(), MemberRole::Member)],
            },
        },
        Update::Meetings {
            from_ms: MONDAY,
            to_ms: MONDAY + 5 * DAY,
            now_ms: NOW,
            meetings: [meeting(1, Audience::Staff), meeting(2, Audience::Guests)].into(),
            more: false,
        },
    ];
    let venue = Venue { id: 1, name: "North room".into(), seats: 8, booked: 0 };
    let venues = Update::Venues { ask: VenueAsk::List, answer: Ok(VenueAnswer::All { venues: vec![venue], may_change: true }) };
    for update in on.into_iter().chain([venues]) {
        h.state_mut().apply(update);
    }
    settle(&mut h);
    h
}

/// What can be tapped here and is too low, with the place it was met at.
fn too_small(h: &Harness<'_, Window>, at: &str, found: &mut BTreeSet<String>) {
    let tapped = [
        Role::Button,
        Role::CheckBox,
        Role::RadioButton,
        Role::ComboBox,
        Role::TextInput,
        Role::MultilineTextInput,
        Role::PasswordInput,
        Role::Slider,
        Role::SpinButton,
    ];
    for node in h.root().children_recursive() {
        let inner = node.accesskit_node();
        if !tapped.contains(&inner.role()) || inner.is_hidden() || inner.raw_bounds().is_none() {
            continue;
        }
        let rect = node.rect();
        if rect.is_positive() && rect.height() < TOUCH_TARGET - 0.01 {
            let name = inner.label().or(inner.value()).unwrap_or_default();
            found.insert(format!("{at}: {name:?} ({:?}) is {:.0} high", inner.role(), rect.height()));
        }
    }
}

/// The names of what can be pressed here, each once.
fn buttons(h: &Harness<'_, Window>) -> BTreeSet<String> {
    let nodes = h.root().children_recursive();
    let pressed = nodes.filter(|node| {
        let node = node.accesskit_node();
        matches!(node.role(), Role::Button | Role::CheckBox | Role::RadioButton | Role::ComboBox) && !node.is_hidden() && !node.is_disabled()
    });
    // Pressing a message shows what can be done with it.
    let messages = ["First words", "Last words"].into_iter().filter(|text| h.query_by_label(text).is_some()).map(str::to_owned);
    pressed.filter_map(|node| node.accesskit_node().label().or(node.accesskit_node().value())).chain(messages).collect()
}

fn press(h: &mut Harness<'_, Window>, name: &str) -> bool {
    let named = |node: &Node<'_>| {
        let inner = node.accesskit_node();
        inner.label().or(inner.value()).as_deref() == Some(name)
            && inner.role() != Role::TextRun
            && !inner.is_hidden()
            && inner.raw_bounds().is_some()
    };
    let mut found: Vec<_> = h.root().children_recursive().filter(named).collect();
    // A text that names a control is not the control.
    found.sort_by_key(|node| node.accesskit_node().role() == Role::Label);
    let Some(button) = found.first() else { return false };
    button.click_accesskit();
    settle(h);
    true
}

/// From the first screen, press everything, and everything on what that opens, `DEPTH` deep. "Ctrl+K" is the list of all
/// commands, for a phone with a keyboard.
#[test]
fn everything_that_is_tapped_is_high_enough() {
    let (mut found, mut screens) = (BTreeSet::new(), BTreeSet::new());
    let mut ways = VecDeque::from([Vec::<String>::new()]);
    while let Some(way) = ways.pop_front() {
        let mut h = phone();
        let gone = way.iter().all(|name| {
            if name == COMMANDS {
                h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
                settle(&mut h);
            }
            name == COMMANDS || press(&mut h, name)
        });
        let here = buttons(&h);
        if !gone || !screens.insert(here.clone()) {
            continue;
        }
        too_small(&h, &way.join(" > "), &mut found);
        if way.len() < DEPTH {
            let first = way.is_empty().then(|| COMMANDS.to_owned());
            ways.extend(here.into_iter().chain(first).map(|name| [way.clone(), vec![name]].concat()));
        }
    }
    assert!(found.is_empty(), "{found:#?}");
    // So that the way in is not lost without a word: what only the last press shows was looked at.
    for last in ["14 days", "Pause until tomorrow", "Keep it", "Report", "Unpin", "Remove sketch.pdf"] {
        assert!(screens.iter().any(|screen| screen.contains(last)), "{last:?} was not met");
    }
}
