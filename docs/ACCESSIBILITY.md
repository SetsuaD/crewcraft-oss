# Accessibility readiness

What the CrewCraft apps do today for people who use a screen reader or braille display, a magnifier, high contrast,
large text, voice control or only a keyboard, and what is known not to work yet. It follows the "Progress" section of
the Craft accessibility standard,
[`standards/accessibility.md`](https://github.com/storytold/craft-contrib/blob/main/standards/accessibility.md): an
app's progress docs say whether its core tasks can be done with a screen reader, with only a keyboard, at 200% text
size and in high contrast.

This is an engineering record, read from the code and tests at the time of writing (2026-11-27). It is not a
user-facing accessibility statement: the Craft suite is discussing a shared one (craft-contrib RFC-0086, open), and
CrewCraft will take it when it lands. Nothing here has been tested with a screen reader, a magnifier or voice control
yet. A tree test is not that test, so this file never says "works with screen readers".

Update this file in the pull request that changes what it describes.

## How the apps reach assistive technology

- The desktop app is egui, built with eframe's `accesskit` feature (`apps/crewcraft/Cargo.toml`). AccessKit publishes
  the window's controls to UI Automation on Windows, NSAccessibility on macOS and AT-SPI on Linux. On Linux that goes
  through `accesskit_unix` and zbus (`deny.toml` explains four accepted advisories on that path).
- The phone apps (`apps/crewcraft-android`, the iOS build of `apps/crewcraft`) draw the same egui window in a phone
  layout. Whether their platform screen readers (TalkBack, VoiceOver) receive that tree has not been checked.
- The web client is not built yet.

## Readiness by core task

"Tested" means a kittest test drives the task through the accessibility tree. "Expected" means the controls are
standard egui widgets that should work this way, with no test that proves it. "Not verified" means nobody has looked.

| Core task | Screen reader | Keyboard only | 200% text | High contrast |
|---|---|---|---|---|
| Join from an invitation link, set up the authenticator | Fields are named from their labels (tested for the invitation link field: `t611k_enroll_way`); the read-only authenticator entry is named "Authenticator entry" and its value is the entry (tested: `t406_keyboard_route`). Each screen's heading is a polite live region, so moving on to the authenticator screen is said while focus stays on nothing (tested: `t407_keyboard_panels`) | Tab goes invitation link, new password, Enroll this device, and Shift+Tab goes back; Enter on the focused button enrolls, and so does Enter in the password field. On the authenticator screen Tab goes entry, Copy entry, code; Enter in the code field confirms once it is a code, and until then focus stays in the field (tested by keyboard: `t406_keyboard_route`). The way in through the organization's page is reachable by Tab but not tested by keyboard | Not verified | Built-in high-contrast theme; the system setting is not followed |
| Sign in | Named (tested: `t305_desktop_window`, `t611h_signin_button`). The sign-in screen's heading is said when the authenticator is set up, and after signing in the status line says "Signed in to" and the organization's name, both as polite live regions while focus stays on nothing; that line goes once focus lands on a control (tested: `t407_keyboard_panels`) | Tab goes email, password, code, Sign in; Enter on Sign in signs in, and so does Enter in any of the three fields once all are filled (tested by keyboard: `t406_keyboard_route`). Sign in with your organization is not tested by keyboard | Not verified | As above |
| Choose a room, read messages | Room buttons are named (tested); a room with something unsent ends in the word "draft" (tested: `t434_unsent_text`); messages are text rows; image previews are images named by their file name (tested: `a11y_image_names`); a new message in another room is announced through a live region (tested: `a11y_announcements`); a new message in the open room is not announced yet | Tab reaches every room button and Enter opens the room (tested by keyboard: `t406_keyboard_route`); after an unread action is confirmed, focus returns to the room button (tested: `t344_mark_unread_window`). Messages themselves are not tested by Tab | Not verified | As above |
| Make a room | The fields are named from their labels, each person found is a checkbox named by their address, and each Remove button says whom it removes. How many people match, a refusal and the room being made are polite live regions; the status line says which room was made, and which rooms someone else added the person to (tested: `t317_new_room_window`) | New room opens the form with focus in its name. Enter goes on to the search and never makes the room; Tab goes on through the people to Create room and Cancel. Esc or Cancel closes it and focus goes back to New room. After a refusal focus is on Create room, and nothing typed is lost (tested by keyboard, wide window and phone layout: `t317_new_room_window`) | Not verified | As above |
| Direct message | The search is named from its label, each person found is a button named by their address, and notes are a button of their own. How many people match, a refusal and waiting for the server are polite live regions; the status line says who the opened conversation is with. Wherever a room is named, a direct message is named by the other person, in the room list, its heading, search results and announcements alike (tested: `t318_direct_window`) | Direct message opens the form with focus in the search. Enter there writes to nobody; Tab goes on through the people to Cancel. Esc or Cancel closes it and focus goes back to Direct message. After a refusal focus is in the search, and nothing typed is lost (tested by keyboard, wide window and phone layout: `t318_direct_window`) | Not verified | As above |
| A room you are no longer in | The status line, a polite live region, says which room the person is no longer in, naming a direct message by the other person, and says several that go in the same moment in one line; a message that could not be sent there is kept as that room's draft and the notice says so (tested: `t319a_room_gone_window`) | Focus is never moved: a room that goes while the person writes elsewhere leaves them writing. When the open conversation goes, no other room opens in its place and focus is on nothing until Tab; on a phone the room list takes its place. After a reconnect the room that was open is still open (tested by keyboard, wide window and phone layout: `t319a_room_gone_window`) | Not verified | As above |
| See and change who is in a room | The Members button is a toggle that says whether the pane is open. In the pane a polite live region says how many people are in the room, or why they could not be read, and another says what each change came to ("Adding ...", "Added ...", or the server's refusal in words). Each person is a line of text with their address, "(you)" and their role as a word; each Change button and each choice is named with the address it is about ("Change bo@example.org", "Make admin: bo@example.org"), each Add button with the address it adds, and a person found who is already in the room is said so in text, so what is counted aloud is what is listed. The question before a removal, a new owner, stepping down or leaving is a live region (tested: `t319b_members_window`) | The pane opens from the Members button with focus on Close members. A person's choices open with focus on the first, a question with focus on its safe answer, and each closes with focus back on the control that opened it; Esc closes the question, then the choices, then the pane, with focus back on the Members button. While a change waits for the server its buttons are disabled; the answer puts focus on that person's Change button, or after a removal on the people search or Close members, only if nothing else has taken focus meanwhile. After adding someone focus stays in the search, and Enter there adds nobody. A list that changes under open choices closes them and leaves focus on a control that is still there. On a phone the pane takes the conversation's place (tested by keyboard, wide window and phone layout: `t319b_members_window`) | Not verified | As above |
| Rename a room and set its topic | The room list, the room's heading and the Members pane's heading read the name people gave the room; two rooms never read the same, so a room that shares its name is followed by the short name the app knows it by. The topic is one line of text under the heading that starts with "Topic:". In the Members pane an admin or an owner has two fields named "Room name" and "Topic" by their visible labels, and the buttons Rename and Set topic (Remove topic when the field is emptied); each button is disabled, and says so, when the field holds what the room already has. A polite live region says that the change is being made and what it came to, or the server's refusal in words (tested: `t319c_room_details_window`) | Tab reaches both fields and buttons. Enter in a field sends it and focus stays there; a change sent from its button puts focus in that button's field, because the button is disabled until the server answers. A field the person has not typed in follows a change someone else made; one they are typing in is kept. An answer that comes after the pane closed is a notice or the status line's announcement (tested by keyboard, wide window and phone layout: `t319c_room_details_window`) | Not verified | As above |
| Send a message | The message box is named "Message" (tested) | Tab reaches the message box from the room list; Enter sends and focus stays in the box (tested by keyboard: `t406_keyboard_route`); Shift+Enter adds a line (tested: `t305_desktop_window`) | Not verified | As above |
| Search, open a result | The search box is named (tested) | Enter searches; opening a result moves the window's focus to the message (tested: `t321_search_focus_window`). Whether that also moves egui's keyboard focus there is not verified. Esc or Close search closes the results, and focus goes back to the search box or the Search button, whichever sent the search (tested by keyboard: `t407_keyboard_panels`) | Not verified | As above |
| Threads, reactions, edit and delete, pins | Controls are named (tested in their window tests) | A message takes focus by Tab, and Enter selects it. Its Delete confirmation, also of someone else's message for an admin or an owner (`t477_moderator_delete`), opens with focus on Keep; Esc or Keep closes it and focus goes back to Delete. The thread pane closes on Esc or Close thread, and focus goes back to the reply count that opened it, or to the message when its Reply opened it (Reply goes away with the selection) (tested by keyboard: `t407_keyboard_panels`). The dialog with an edited message's earlier versions opens with focus on Done, Tab reaches each version, and Esc or Done gives the focus back to its button (`t479_earlier_versions`). Reactions, edit, pins and writing a reply are not tested by keyboard | Not verified | As above |
| Quote replies | The quote above a message is a button named with whom and what it quotes; the row above the composer says what is being quoted; a quoted message deleted meanwhile is said through a live region (tested) | Quote on a selected message puts focus in the composer; Esc or Cancel quote takes it back, with focus on the message; Enter on a quote goes to the quoted message (tested by keyboard: `t342b_quotes_window`) | Not verified | As above |
| Forwarding | The form's search and its results are labelled; how many rooms were found, that a message is on its way, a refusal and the answer are said through live regions (tested); a forwarded message says who wrote it as text above its words | Forward on a selected message opens the form with focus in the search; choosing a room sends nothing and moves focus to the Forward button, which names the room; Esc or Cancel closes the form; focus comes back to the message (tested by keyboard: `t440_forward_window`) | Not verified | As above |
| Important and urgent messages | A marked message says Important or Urgent as text above its words, so colour is never the only sign; what was chosen for the message being written stands above the composer in a live region, and each urgent message that waits to be read is said in the status line (tested) | Importance opens the choices with focus on the first; choosing one moves focus to the composer; Esc or Cancel importance gives focus back to the button; Make it normal takes the mark off again (tested by keyboard: `t441_importance_window`) | Not verified | As above |
| People to mention | How many people fit what is typed, and which keys take or reach them, is said through a live region; each person is a button named with their address (tested) | The box keeps the focus while one types; Enter takes the first person while the name fits nobody yet, and otherwise sends as ever; Up or Down moves the focus to the people; Esc puts them away with the focus back in the box (tested by keyboard: `t442_mentions_window`) | Not verified | As above |
| What a room notifies of | Three radio buttons after the words "Notify me of:", each with its state; the room list says "mentions only" or "muted" in words (tested) | Tab reaches each one, Space or Enter chooses it (tested: `t443_mentions_only_window`) | Not verified | As above |
| A call that rings | Who calls and in which room is a live region at the top of the window, said when it starts to ring; a tone and a notification say the same (tested) | Join and Not now are the first buttons after the status line, and Ctrl+K answers with "Answer the call that rings"; the focus stays where it is when the call comes, and Not now gives it to the message box (tested: `t476_call_rings`). After 30 seconds the bar goes; Join call stays in the room's header | Not verified | As above |
| Pictures of a call | Each a button named for whose camera or screen it is, with "speaking" while they do and whether it is the large one (tested); a camera or screen that comes is announced | Tab reaches each picture in the order they are drawn; Enter makes it large and small again. Ctrl+Shift+D turns one's own camera on and off (tested: `t459_call_stage`). On a phone the button that changes the camera is named for the one it changes to (tested: `t461_other_camera`) | Not verified | As above |
| Choose the microphone, speaker and camera for calls | Lists of choices named by the device; one that is chosen and unplugged says "not there now"; what the search for devices found is a live region (tested: `t452_choose_devices`, `t462_choose_camera`) | From the call bar or the Ctrl+K box; Tab and Space choose, the chosen one scrolls into view, Esc closes and gives focus back (tested) | Not verified | As above |
| Share a screen | A button in the call bar; the dialog is a list of choices named by the title of the screen or window, and starts on the first (tested: `t460_share`). That sharing began or ended is announced, and the call bar says it all the while | From the call bar or the Ctrl+K box; Tab and Space choose, Enter on "Share" shares, Esc closes and gives focus back (tested). Choosing alone shares nothing. The dialog of the operating system is its own | Not verified | As above |
| Quiet hours | A dialog; whether it is quiet now, and until when, is a live region; the two times are labelled boxes, and a time that cannot be read is said in words | The dialog keeps Tab inside it, Esc closes it and the focus goes back to the button that opened it (tested: `t444_quiet_hours_window`) | Not verified | As above |
| Light, dark or automatic colors, and the theme | Radio buttons, each with its state; every theme on offer has passed the contrast check below (tested: `t314_themes`) | A button in the title bar (on a phone in Account) or a command opens the dialog with the focus on what is set; Tab and Space choose, and it shows at once; Esc closes it and the focus goes back to the button (tested: `t470_colors`) | Not verified | As above |
| Narrow the room list | Four buttons, each named in full ("Unread only") and with its state; how many rooms are shown, or that none is, is a live region (tested) | Tab reaches each, Space or Enter chooses; focus that would go to a room that is not listed goes to the button that is chosen (tested: `t446_room_filters_window`) | Not verified | As above |
| Your own sections of the room list | A heading is a button with its name, how many of its rooms are unread while they are folded away, and whether it is expanded (tested). In the dialog each button is named with its section ("Up: Clients"), and what a change did, or why it was not made, is a live region (tested) | A button in the room's options or a command opens the dialog; everything in it is a button, a radio button or a text box, no dragging. A section keeps the focus as it moves; after a new name focus is on it, after a removal in the box for a new one; Esc takes back a question or a name first, then closes the dialog, with focus back where it was (tested: `t447_sections_window`) | Not verified | As above |
| The version and the licenses | A list of buttons, each named by the software and its license; a box narrows it, and how many are shown is a live region; a license is plain text | A button in the title bar (on a phone in Account, and under the forms before signing in) or a command opens the dialog with the focus on Done; Enter on a name shows its text with the focus on the way back; Esc goes back to that name first, then closes the dialog, and the focus goes back to the button that opened it (tested: `t471_about`) | Not verified | As above |
| A pasted picture | It becomes a file of the message, by name, with a Remove button; that it is on its way is a live region, and why a picture was not taken shows in the status line | Ctrl+V in the message box; the focus stays there (tested: `t472_paste_picture`) | Not verified | As above |
| Format the message being written | Buttons named for what they do; the Format button says whether they are shown. The marks are part of the text, so a screen reader reads them there | Tab from Format goes along the buttons; one does its work on what was selected and gives the focus back to the message box, with the same words selected; Ctrl+B, Ctrl+I and Ctrl+E do it from the box (tested: `t475_format_buttons`) | Not verified | As above |
| Links in a message | Each is a link of its own after the message, named by its words, with where it goes as its description (tested: `t473_links_and_formatting`); a message with lists, quotes or code is one text, with its bullets, numbers and `>` (tested: `t474_lists_quotes_code`); bold, italic, struck and code are not said | Tab goes from the message to its links; Enter opens one, and where it goes shows while it has the focus (tested) | Not verified | As above; links are underlined, so color is not the only sign |
| Your own devices | Each button is named with its device and that device's number ("Remove: Phone, device 8"), because two devices may have one name; what a change did, or why it was not made, is a live region (tested) | A button in the title bar (on a phone in Account) or a command opens the dialog with the focus on Done; removing asks once more, with the focus on the answer; Esc takes back the question first, then closes the dialog, and the focus goes back to the button that opened it (tested: `t469_own_devices_window`) | Not verified | As above |
| Go to a room, a person or a command | The box is named "Room, person or command"; a live region says how many were found and which keys take or reach them; each is a button named with the room or the command, which also tells its shortcut (tested) | Ctrl+K or Go to in the app bar opens it with the focus in the box; Enter takes the first, Down moves the focus into the list, Esc closes it and the focus goes back to where it was; going to a room moves the focus to its message box (tested by keyboard: `t445_go_to_window`) | Not verified | As above |
| Status: who is there, and one's own | A direct message's button is named with its person and their state ("bo@example.org, busy"); under its heading, in Members and in Calls the state is written out with the person's line; the mark is another shape for each state; the button that opens the dialog says the state; a refusal and what was set are live regions (tested: `t481_presence_window`) | Status in the title bar (on a phone in Account) or a command opens the dialog with the focus on what is chosen; Enter in the message saves; Esc or Cancel changes nothing; the focus goes back to the button (tested) | Not verified | The marks' colours are exempt from the contrast rule: words and shapes say the same |
| Who is writing | A line of text above the message box ("bo@example.org is writing") that can be read there. It is deliberately not announced: it comes and goes every few seconds while somebody reads or writes; the message itself is announced (tested: `t483_writing_window`) | Nothing to operate; nothing moves when it appears (tested) | Not verified | Weak text in the theme's own color |
| Calls: past calls, missed calls, people to call | Each button is named with its room or person ("Call bo@example.org"); a missed call says so in words; reading, an empty list and a failure are said in a live region (tested: `t480_calls_page`) | Ctrl+6 or Calls in the app bar opens the page (on a phone a button over the rooms); Tab goes through the calls and the list follows; Show earlier calls puts the focus on the first call it adds; Esc or Close calls gives the focus back to the button (tested) | Not verified | As above |
| Calendar: schedule, edit, cancel, join a meeting | Buttons are named with the meeting's title ("Join Weekly review"); the form's fields are named from their labels; a cancelled meeting says "(cancelled)" in its title, not by colour (tested: `t370b_calendar_window`); a refused save is also announced through the status line | The form opens with focus in its title; Tab goes title, start, length, agenda, Save, Discard changes, and Enter in a one-line field saves (tested by keyboard: `t370b2_calendar_keyboard`). Esc closes the form unsaved; the Cancel confirmation opens with focus on Keep the meeting, and Esc keeps the meeting. When the form or the confirmation closes, by Esc or its own button, focus goes back to the Edit, Schedule a meeting or Cancel button that opened it. Esc with nothing open inside the Calendar, or Close calendar, closes it and focus goes back to the Calendar button (tested by keyboard: `t406_keyboard_route`) | Not verified | As above |
| Calendar guest lobby | Guest controls name their actions and relevant visitor or meeting. A waiting-count increase is announced through the polite status region (tested by `t370d_guest_lobby_window`). | Native controls take keyboard focus. Waiting notices leave focus where it is. The lobby opens with focus on Back to calendar; Esc leaves it and focus goes back to its Lobby button. Its confirmations (direct entry, closing the link, removing a guest) open with focus on the answer that changes nothing; Esc or that answer dismisses them and focus goes back to the control that asked (tested by keyboard: `t406_keyboard_route`). After a confirmed removal or closing of the link, focus goes to Back to calendar, the lobby's first control, and stays there when the lobby reports the change (tested by keyboard: `t407_keyboard_panels`) | Not verified | As above |
| Attach a file | The Attach file button and the path entry are named from their labels (tested) | Attach file opens a path entry that takes focus; Enter attaches, Esc closes, and focus returns to the button (tested by keyboard: `a11y_attach_keyboard`). There is no file browser: the full path is typed or pasted. On a phone, Attach photo and Attach file open the system's own pickers, which bring their own accessibility; a live region says how many files are being added, and Send is disabled until they are there (T429, T431) | Not verified | As above |

## What the apps do today

- **Names.** Text fields are labelled through `labelled_by`, so their accessible name is their visible label
  (`crates/desktop-ui/src/lib.rs`). Buttons carry their text as their name. Image previews carry their file name. The window tests find controls by these
  names through the AccessKit tree: `get_by_label` and `query_by_label`, about 280 uses across `crates/desktop-ui/tests`
  and `apps/crewcraft/tests`.
- **Real focus.** Where the window moves focus on purpose, it uses egui's `request_focus`, not only a highlight.
  Examples: returning to the room button after a confirmed unread action (T344), returning to the control that
  opened the Calendar's form, a confirmation, the guest lobby or the attach path entry when it closes (T406), and
  returning to the control that opened a message's Delete confirmation, the thread pane, Files, Saved, Activity or the
  search results when it closes (T407).
- **A new screen starts with nothing focused, and is said.** Going from joining to the authenticator, to sign-in and to
  the chat clears focus, so the first Tab reaches the new screen's first control rather than whatever shares an old
  control's id. Focus is not put into a text field on its own: on a phone that would raise the on-screen keyboard
  unasked. Instead the joining, authenticator and sign-in screens share one heading that is a polite live region, so
  its text changes with the screen, and the chat's status line says "Signed in to" and the organization's name (T407).
- **Contrast.** Every theme, built-in or an installed addon, must pass WCAG 2.2 AA contrast before it is used: 4.5:1
  for text and 3:1 for controls and the focus ring, on each background it is drawn on (`crates/theme/src/lib.rs`, the
  contrast rule table; REQUIREMENTS 2.19). A theme that fails is refused and the default applies (`t314_themes`).
- **Themes.** Light, dark, follow the system's light or dark choice, and a built-in high-contrast theme
  (`crewcraft-high-contrast`), chosen in the app under Colors (T470).
- **Announcements.** Changes away from focus go to the status line, a polite AccessKit live region: new messages in
  another room, a call someone starts, the connection lost and back, errors and hints, and arriving in the chat after
  signing in. That last line goes once focus lands on a control.
- **System notifications add to the announcements; they replace none.** A new message in a room that is not on
  screen is shown as a notification by the operating system (Linux and Windows, T348), which its own screen reader
  and keyboard reach. The status line and the room list's unread count say the same inside the app, so nothing
  depends on seeing the notification. Choosing one opens the room with real focus on its entry in the room list and
  the status line says which room was opened. A notification has the room's name and the sender's line, never a
  control of its own. Where the system has no notifications to give, the status line says so once. Not tried with a
  screen reader on either system.
- **Attention in the taskbar or dock is never the only signal.** For a new message or a ringing call while the window
  is in the background the app asks the system for attention (T349), which the system shows its own way: a flashing
  taskbar entry, a bouncing dock icon. The same news is in the status line, the room list, the tray icon and, for a
  message, a system notification, so nothing depends on seeing the flash. It stops when the window has the keyboard.
- **Colour is not the only signal for presence.** The contrast rules exempt presence colours because presence is also
  shown by the icon's shape (`crates/theme/src/lib.rs`).

## Known gaps

Each gap names the standard's rule it falls under. The "Known failures" items of the standard are marked (KF).

1. **Partly closed: live-region announcements** (rule 4, KF "a state change nobody hears"). The status line at the
   top of the window is a polite live region: a new message in another room, a call someone starts, a lost
   connection, the connection coming back and every error or hint shown there are announced without moving focus
   (`a11y_announcements` reads the tree and checks focus stays put). Still not announced: a new message in the open
   room, a finished upload, a search result count and "sent".
2. **Closed: drag-only file attachment** (rule 7, KF "an action that only works by dragging"). The composer has an
   Attach file button that opens a path entry; Enter attaches the file through the same command a dropped file uses.
   What remains: there is no file browser, so the person types or pastes the file's full path. A browser drawn in
   egui would need the window to list folders, which it does not do today (it touches no disk).
3. **Closed: image previews are named** (rule 5). The previews under messages (T333) are image nodes whose name is
   their file name, read back from the tree in `a11y_image_names`. The name is the file name only: CrewCraft has no
   way yet for the sender to write a description of the picture.
4. **System settings are not followed** (rule 6). The app follows the system's light or dark choice, but not its high
   contrast mode, text size or reduced motion setting. High contrast is a theme the person chooses. Text sizes come
   from the theme, and the app sets no zoom.
5. **Mostly closed: keyboard shortcuts** (rule 1). F1 lists them, and the arrows scroll the list where the window is
   short; what has no shortcut is found by name with Ctrl+K. F6 goes between the open room in the list and the message
   box (`t445_go_to_window`). It does not reach the thread or the Members pane yet, and the shortcuts cannot be changed.
6. **Mostly closed: Esc** (rule 1). Esc closes the attach path entry (`a11y_attach_keyboard`) and, in the Calendar,
   the guest lobby's confirmations, the lobby, the meeting form, the Cancel confirmation and the area itself, innermost
   first, with focus back on the control that opened what closed (`t406_keyboard_route`). In the wide chat window it
   closes the Activity, Saved or Files pane, else the search results, else a message's Delete confirmation, else the
   Members pane (`t319b_members_window`), else the thread pane, with focus back on the app-bar button, the search box
   or Search button, Delete, the Members button, or the reply count or message that opened the thread
   (`t407_keyboard_panels`). Still not handled: Esc in the phone layout outside the Calendar, the New room and Direct
   message forms and the Members pane; opening Files, Saved or Activity leaves focus on its app-bar button rather than
   moving into the pane; and after a confirmed Delete, focus is not placed anywhere.
7. **Partly closed: keyboard paths in tests** (Checks). Driven by keyboard only in tests: joining, the authenticator,
   sign-in, opening a room and sending (`t406_keyboard_route`), the calendar form (`t370b2_calendar_keyboard`) and its
   panels and the guest lobby (`t406_keyboard_route`, `t407_keyboard_panels`), attaching a file
   (`a11y_attach_keyboard`), focus after an unread action and the search focus, and opening and closing a message's
   Delete confirmation, the thread pane, Files, Saved, Activity and the search results (`t407_keyboard_panels`). Still
   untested: reactions, editing, pins and writing a reply by Tab; what is inside Files, Saved and Activity; the
   organization sign-in buttons; the phone layout; and focus visibility in both themes.
8. **The keyboard focus indicator is not checked as such** (rule 2). The theme's `focus-ring` colour passes 3:1, but it
   is drawn as the pressed-state outline. Whether egui's keyboard focus outline uses a checked colour in every theme
   has not been verified.
9. **No check of what the platform reports** (Checks). Nothing reads the running app through UI Automation, AT-SPI or
   NSAccessibility. The Craft suite runs such checks in its hosted CI, which CrewCraft does not use.
10. **Not checked on phones or with real assistive technology.** No TalkBack, VoiceOver, NVDA, Narrator or Orca run
    has been recorded: what a native screen reader says is not yet observed on a real desktop.
11. **Partly closed: a new screen is announced** (rule 4). Focus still stays on nothing after a screen changes, so no
    field raises a phone's keyboard unasked (`t421_ios_window` keeps that off). The joining, authenticator and sign-in
    screens share one heading that is a polite live region, so moving from one to the next changes its text; after
    signing in, the chat's status line says so as a live region (`t407_keyboard_panels` reads both from the tree).
    Not checked: whether a screen reader speaks a live region that appears with a new screen rather than changing in
    place (the chat's line after signing in, the sign-in heading after signing out), which waits on gap 10.

## Next steps, in order

1. Done: a button that attaches a file without dragging (gap 2). A file browser drawn in egui could follow.
2. Done: names for image previews, from the file name (gap 3).
3. Announce new messages in the open room, sent messages, upload results and search result counts through the
   status line's live region (the rest of gap 1).
4. Partly done: keyboard tests for join, sign-in, send and the Calendar's panels, with Esc there (T406), and Esc with
   focus return for the chat's panes and confirmations, and announcing a new screen (T407). Still to do: F6 (gap 5),
   Esc in the phone layout and the rest of gaps 6 and 7, and checking the screen announcements with a real screen
   reader (gaps 10 and 11).
5. Follow the system's high contrast and text size settings (gap 4).
6. A first manual pass with NVDA on Windows and Orca on Linux over the core tasks, recorded in this file (gap 10).
