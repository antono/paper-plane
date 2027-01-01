# End-to-end tests

The application is run for real (the Devel build, under Xvfb and a private
D-Bus session), with TDLib replaced by a scripted fake, and driven through
automation actions over D-Bus. The tests check both what the UI shows and what
the application asked "TDLib" for.

The artifacts directory (`--artifacts`) holds, per test, the profile,
`app.log`, the request log of the fake (`requests.jsonl`) and the screenshots
(`automation/*.png`).

## Pieces

| Path | What |
| --- | --- |
| `fake-tdjson/` | `libtdjson.so.<version>` that implements `td_create_client_id`, `td_send`, `td_receive` on top of a scenario. Built from the `tdlib-rs` types, so its objects follow the TL schema the app is built against. |
| `scenarios/*.json` | Users, chats, messages, the login mode and injected failures (`"fail": {"viewMessages": {...}}`). |
| `../../src/automation.rs` | GActions of the Devel profile: `auto-state`, `auto-list-chats`, `auto-open-chat`, `auto-send-text`, `auto-screenshot`, `auto-submit-phone`, `auto-submit-code`. |
| `run.py` | Starts the app with the fake through `LD_LIBRARY_PATH`, drives it with `gdbus` and asserts. |

`build-aux/e2e.sh` does all of it: it builds the Devel profile, installs it
into `_inst`, builds the fake for the TDLib the app links and runs the tests
under Xvfb, keeping the artifacts in `_e2e` (`BUILD_DIR`, `PREFIX` and
`ARTIFACTS` change them); its arguments go to `run.py`:

```sh
build-aux/e2e.sh                  # all the tests
build-aux/e2e.sh -k new-group     # those whose name contains it
```

The same by hand, against a Devel build installed into a prefix:

```sh
meson setup _build -Dprofile=development -Dprefix=$PWD/_inst && meson install -C _build
glib-compile-schemas _inst/share/glib-2.0/schemas
# the fake is built with the schema of the TDLib the app is built against
(cd tests/e2e/fake-tdjson && TDLIB_RS_TL_FILE=tl/api_$(pkg-config --modversion tdjson).tl cargo build)
GDK_BACKEND=x11 GSK_RENDERER=cairo dbus-run-session -- \
  xvfb-run -a -s "-screen 0 1280x800x24" python3 tests/e2e/run.py \
  --app _inst/bin/paper-plane \
  --fake-lib tests/e2e/fake-tdjson/target/debug/libtdjson.so --artifacts /tmp/e2e
```

`xvfb-run`'s default screen (8-bit) is not enough for GTK to draw; use 24-bit.

The Meson tests (clippy, the unit tests and the GTK checks, which need a
display) of the same build, failing instead of skipping the GTK checks when
there is no display:

```sh
GDK_BACKEND=x11 GSK_RENDERER=cairo LIBGL_ALWAYS_SOFTWARE=1 GTK_A11Y=none PAPER_PLANE_REQUIRE_DISPLAY=1 \
  dbus-run-session -- xvfb-run -a -s "-screen 0 1280x800x24" meson test -C _build --print-errorlogs --num-processes 1
```

The packaging checks run with `meson test -C _build --setup packaging --suite packaging`.
The mutation check (`tests/mutations.py`) and the coverage map
(`tests/COVERAGE.md`, `tests/check_coverage.py`) run on the same build
directory.

## The current tests

- **chat-list-open-and-send**: the chat list of the session, opening a chat
  loads its history, a screenshot is rendered, text typed into the composer is
  sent (`sendMessage`), and the pending message is replaced by the sent one;
  quitting closes TDLib.
- **login-with-phone-number**: phone number, a wrong code, the right code.
- **survives-unsupported-auth-state**: TDLib asks for a login email address,
  which the app does not implement (it aborted before vitlav's fix 74f246d0).
- **survives-failing-view-messages**: TDLib rejects `viewMessages`. This test
  found a crash (the result was unwrapped), fixed in consolidated@a8e73279.
- **animated-emoji-have-skin-tones**: messages of a single emoji with a skin
  tone modifier; as TDLib, the fake sends the animation of the emoji without
  the modifier and `animatedEmoji.fitzpatrick_type`, and the app draws it with
  that skin tone (`animation` lines of `auto-state`).
- **links-and-tables**: mentions are links, the menu opened on a link
  (`auto-link-menu`) has the item that copies it, and the tables of rich
  messages are drawn as tables, on a phone (360×720) too. The messages of the
  scenario give their `content` as TDLib objects.
- **preferences-pages**: the pages of the preferences and the page of the MCP
  server (`auto-preferences`); the tabs are at the top, and at the bottom on a
  phone (360×720), where none of their names is cut (the `preferences` line of
  `auto-state`).
- **album-photos-open-as-clicked**, **opened-photos-are-downloaded-without-auto-download**:
  photos of an album (`album`, with images of their own in `files`, which take
  `download_delay_ms` to download) are opened in the media viewer by clicks
  (`auto-click-photo`); the page on screen (the `viewer` line of `auto-state`)
  is the clicked photo, first as the chat shows it, then in its full size.
- **gifs-play-and-pause-on-click**: a GIF (the fake sends a two-second WebM,
  `fake-tdjson/data/animation.webm`) is downloaded but not played until a
  click; clicks on its tile (`auto-click-animations`, through the click
  gesture of the tile) play, pause and play it again (`gif` lines of
  `auto-state`). The tile used to lose its click handler once its stream
  was created, so the second click did nothing. As Telegram, the fake sends
  the thumbnail of the GIF as a video, whose first frame must be the preview
  instead of the blurred minithumbnail.
- **gifs-are-previewed-by-their-thumbnail**: with the automatic download of
  videos off, a GIF is previewed by the first frame of its MPEG4 thumbnail.
- **gifs-without-a-thumbnail-show-their-first-frame**: a GIF without a
  thumbnail and one whose thumbnail fails to download (`animation_thumbnail`
  of the scenario) are previewed by the first frame of their video.
- **deleted-and-edited-messages-are-kept**: with `keep-deleted-messages` on,
  Alice edits and deletes her messages (the `remote` events of the scenario,
  played after the user sends a given text). The deleted message stays,
  marked as deleted, the edit history lists both versions, a message the
  user deletes is removed, and after a restart with the same profile (and
  the server state of `archive-after-restart.json`) the archive still shows
  both. The fake keeps a `td.binlog` in the database directory, as TDLib
  does, so the restarted application finds the session again.

- **history-is-filled-whatever-the-way-back**: as TDLib, the fake answers
  the first `getChatHistory` of an opened chat with three messages and every
  one after 150 ms (`history_first_page`, `history_delay_ms` of
  `history-comes-back.json`). A long chat opened again after other chats,
  waited for or switched faster than the answers come, is filled and loads
  older messages on a scroll up, also on one made before the view reached
  the bottom; opened at two new messages, it does not stay at the three
  messages of the first answer, which cannot be scrolled.
- **search-opens-the-found-chat**: a chat found by the sidebar search
  (a person's chat, the Saved Messages, a contact without a chat yet, whose
  private chat is then created) opens with a tap on its result: the search
  closes, the chat list selects the found chat, and on a phone (360×720) the
  chat is shown instead of the chat list (`auto-begin-search`,
  `auto-search-activate`, the `split`, `sidebar-page` and `selected-chat`
  lines of `auto-state`).
- **search-in-the-open-chat**: Ctrl+F searches in the open chat
  (`searchChatMessages`), or only in the open topic of a forum; the results
  replace the history, one of them is shown in it with "2 of 3" in the header,
  the keys step through them (`auto-chat-search`, `auto-chat-search-key`, the
  `chat-search` and `chat-search-result` lines of `auto-state`), and Escape
  goes back to the results and to the newest messages.
- **contacts-open-the-chosen-chat**: a contact chosen in the contacts window
  (`auto-show-contacts`, `auto-contacts-activate`, the `contact` lines of
  `auto-state`) opens as a found chat does: the window closes, the chat is
  selected and, on a phone, shown; a contact without a chat gets one.
- **new-group-and-channel**: a group is created from the dialog of the main
  menu with two contacts, one of whom the privacy settings keep out (the
  scenario's `uninvitable`, named in a toast), and a channel with a
  description; each new chat is opened and listed (`getContacts`,
  `createNewBasicGroupChat`, `createNewSupergroupChat`).

- **hotkeys-follow-the-config-file**: the hotkeys, run by `auto-hotkey`
  through the same shortcut controllers as the keyboard (along the focus, the
  capturing ones first): the next and previous chat and the chats by number,
  Up in the empty composer edits the last own message (`getMarkdownText`),
  Ctrl+Up/Down choose the message to reply to, Ctrl+B puts the marks of bold
  text, Shift+Tab focuses the newest message, R replies to it and Escape goes
  back (the `focus`, `action-bar` and `composer-text` lines of `auto-state`).
  Then `hotkeys.toml` is written: its key replaces the default at once, and a
  wrong entry is shown in a toast.
- **arrows-move-between-folders-and-chats**: with the folders above the chats
  and on their left (`folders.json`), the arrows show the next and the
  previous folder, go to the chats and back, and move along the chats without
  opening them (`auto-focus-chat-list`, the `sidebar-focus` and
  `selected-folder` lines of `auto-state`).
- **group-members-and-management**: the profile of a forum the user owns
  (`forum-owner.json`) shows its members first, with their roles and the
  actions of their menus (the `member`, `management` and `invite-link`
  lines of `auto-state`); through `auto-member-action` the owner makes Alice
  an admin (`setChatMemberStatus`, without the right to promote) and
  dismisses her, and removes Bob (`banChatMember`); `auto-manage` searches
  the members (`getSupergroupMembers` with a query), copies the primary
  invite link (made once, `replacePrimaryChatInviteLink`), creates another
  (`createChatInviteLink`), resets the primary one and turns on the approval
  of new members (`toggleSupergroupJoinByRequest`); a click on Alice opens
  her profile over that of the group.
- **group-members-without-admin-rights**: an ordinary member of the forum
  sees the members and their roles, with no actions and no management of
  the links.
- **group-made-public-and-private**: the owner of a new basic group types
  its public link (`auto-manage` `username`): a taken one (the scenario's
  `taken_usernames`) and a short one are refused with a toast after
  `checkChatUsername`, with nothing changed; a pasted `https://t.me/…` link
  makes a supergroup of the group (`upgradeBasicGroupChatToSupergroupChat`,
  then `setSupergroupUsername`), which is opened with its profile instead of
  the basic group (the `public-link` line of `auto-state`); an empty link
  makes it private again.
- **profile-message-block-and-report-spam**: the profile of Alice, opened
  from her avatar in the forum, shows the Message button and the menu with
  Block and Report Spam (the `profile-actions` line of `auto-state`);
  `auto-manage` `block` asks first (the `alert` line of `auto-state`,
  answered by `auto-dialog-response`) and blocks her
  (`setMessageSenderBlockList`; the fake sends `updateChatBlockList`, and
  the menu offers Unblock), `unblock` unblocks her, a cancelled
  `report-spam` sends nothing, and a confirmed one asks `reportChat` twice:
  the fake wants a reason first, and the user picks Spam; `message` opens
  her chat and closes the profile, and her profile opened from her chat has
  no Message button.
- **mcp-server-with-and-without-the-window**: the MCP server (`src/mcp`)
  through `paper-plane --mcp`, with settings in a key file shared with the
  bridge and a short runtime directory of its own. Next to the open window: a
  wrong token is refused, chats are listed and found, the messages of one
  person are searched, a reply sent through MCP shows in the window, own
  messages are edited and deleted while those of others are refused (nothing
  is deleted), the read mode announces the changed tools and refuses writing,
  and removing the client disconnects it. Without Paper Plane: the bridge
  starts it without a window, opening it shows the window of that process
  while the session goes on, closing the window keeps it for a connected
  client, and it quits after the last client leaves; turned off, the bridge
  starts nothing and says why.
- **voice-notes-are-transcribed**: the button of a voice note asks for its
  transcript (`recognizeSpeech`), which shows as it arrives, is hidden and
  shown again without another request; a voice note that is too long says so.
- **speech-is-recognized-on-this-computer**: without a speech model, the
  transcript button of a voice note and the microphone of the composer ask
  before one is downloaded; with one (`auto-fake-speech`: a fixed text instead
  of a model and a microphone) the voice note is transcribed without Telegram,
  a dictation is written after the typed text, a message is sent with its last
  words, and opening another chat ends the dictation.
- **mcp-tools**: the tools of the MCP server on a forum, a chat with a photo,
  a voice message, a file and a poll, and two folders (`mcp-tools.json`): the
  chats of a folder and page by page, the history of a topic and by date,
  what is unread (which marks nothing as read), search in one and in all
  chats, a message by its link, a photo downloaded and returned as an image,
  a voice message transcribed; files, an album and a voice message sent while
  hidden files, links to them and the database are refused; a message that
  Telegram refuses (`refused_texts`) is an error; forwarding, a vote, a
  reaction, a draft and reading.

## Why a fake libtdjson (investigation, 2026-11)

Options that were considered:

1. **Telegram's test data centers.** Real servers that accept synthetic
   accounts: phone numbers `99966XYYYY` (X = DC 1–3), the login code is the DC
   digit five times; the app supports them with `--test-dc`. Real protocol and
   TDLib, but needs the network (not in a build sandbox), accounts are shared
   and reset, and timing is not deterministic. Good for a manual or nightly
   smoke test, not for CI. The automation actions work against them too.
2. **An open-source MTProto server** posing as Telegram:
   teamgram-server (Go, a full server with its own service dependencies),
   [gramsrv](https://github.com/iamxvbaba/gramsrv) (says it supports a TDLib
   fork), [telesrv](https://telesrv.net/) (experimental). TDLib only talks to
   Telegram's DC addresses and RSA keys, so these need a patched TDLib, and the
   server has to keep up with TDLib's layer (227 for TDLib 1.8.65). Not tried,
   so whether stock or patched TDLib connects to any of them is unverified; a
   full server is also more than UI tests need.
3. **A fake libtdjson** (chosen). The app only uses three C functions of
   TDLib's JSON interface, so a library with the same SONAME replaces it
   through `LD_LIBRARY_PATH`. Deterministic, offline, runs in a build sandbox,
   and failures can be injected per request. It does not test TDLib itself,
   and the fake has to grow with the requests the app makes (unknown requests
   are answered with an error and marked `"unsupported"` in the request log).

For driving the UI, the automation bridge (GActions, adapted from Yacha's
modernization branch) acts on the application's objects. Input-level tests
(clicks, keys) would need the accessibility tree:
[WayDriver](https://discourse.gnome.org/t/waydriver-playwright-style-functional-testing-for-gtk-apps/34836)
(Rust, headless Mutter, Playwright-style) or
Dogtail (AT-SPI, Wayland support since 1.0).
Both run headless; GTK 4 registers its accessibility tree only on the session
bus, which WayDriver works around. A next step could combine them with this
fake.

## Next steps

- Scenarios for messages in groups and channels, media (photos, albums, voice notes,
  stickers), reactions, edits and deletions.
- Replay a recorded `requests.jsonl` to check that a change does not alter
  what the app asks TDLib for.
- Input-level tests with WayDriver or Dogtail on top of the fake.

## Static analysis and sanitizers

`build-aux/analyze.sh` runs them on a Devel build installed into a prefix (the
`_build` and `_inst` of the commands above; `BUILD`, `PREFIX`, `FEATURES`,
`FAKE_LIB` and `ANALYZE_DIR` override the defaults, `CARGO_TARGET_DIR` the
target directory of clippy):

| Command | What |
| --- | --- |
| `clippy` | `cargo clippy --all-targets -W clippy::pedantic -W clippy::nursery`, a report counted by kind (`_analyze/clippy.txt`); the style lints are not meant to be fixed wholesale. |
| `panics` | Every `unwrap`, `expect`, unchecked indexing and slicing, `panic!`, `unreachable!` and `unimplemented!` of the application code (`_analyze/panics.txt`), to review the ones on data of TDLib, of the network and of files. |
| `audit` | `cargo audit` of `Cargo.lock` (the advisory database is fetched on the first run). |
| `asan-unit` | The unit tests and the GTK checks built with AddressSanitizer and run with LeakSanitizer, under Xvfb. |
| `asan-e2e` | The end-to-end tests against an AddressSanitizer build of the application (arguments go to `run.py`, e.g. `-k chat-list`). |
| `glib-e2e` | The end-to-end tests with `G_DEBUG=fatal-criticals`: a GLib critical aborts the application. |

AddressSanitizer needs a nightly feature, enabled with `RUSTC_BOOTSTRAP=1`.
When the Rust toolchain ships no sanitizer runtime
(`lib/rustlib/x86_64-unknown-linux-gnu/lib/librustc-*_rt.asan.a`, missing
in many distribution packages), the runtime of GCC (`libasan`) is linked
instead with `-Zexternal-clangrt`. The standard library is not instrumented
then (that needs `-Zbuild-std` and `rust-src`), but the heap of the whole
process is, so the code of Paper Plane and of the C libraries it calls
(libvpx, TDLib, GTK) is checked.

`tests/lsan.supp` suppresses the leaks of fontconfig, Pango, HarfBuzz, the
GObject type system, the process-wide objects of GTK and two leaks of gtk4-rs
(the closures of template callbacks and the parameters of closure
expressions), each with the reason.
The application leaves with `_exit()` (see `src/main.rs`), so leaks are only
checked in the unit tests, not in the end-to-end ones.

Besides the criticals, `run.py` fails a test when the application logs a
critical of any library or a warning of GTK, libadwaita or GObject.
`G_DEBUG=fatal-warnings` (with `GDK_DEBUG=no-portals`, as the portals of a
test session have no backend) also makes every warning fatal; GDK of the X11
backend still warns `gdk_frame_timings_submitted() called on submitted frame`
in `media-replies-reactions-and-permissions`, which is not an error of the
application.
