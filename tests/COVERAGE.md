# What tests what

Every feature and fix merged into `consolidated` from the forks, and the tests
that exercise it. `tests/check_coverage.py` checks this table against the
logs of a test run: every listed test must have run and passed, and every
merged commit (except translations, CI and docs) must be listed.

That shows the tests ran, not that they test the feature. `tests/mutations.py`
does: for every feature it breaks the merged code (a small, compiling partial
revert of the commit) and requires the listed test to fail; every row of the
table has at least one mutation (check_coverage.py checks that too). On
2026-11-22 all 92 mutations were caught, the end-to-end ones included.

Coverage is per behaviour, not per commit: an independent review on
2026-11-20 found behaviours of large commits that the first map missed. They
are covered now as far as listed below, and the rest is under "Known gaps".

glib catches panics inside futures spawned on a main context and only logs
them, so a GTK check does not fail on a panic in a spawned task. The
end-to-end tests do (they fail on "panicked" in the application log); GTK
checks call such code directly where they can.

Test kinds:

- `unit:<path>`: a Rust unit test (`cargo test` output, `test <path> ... ok`).
- `gtk:<line>`: a check inside the `ui::tests::gtk` test, which prints that line.
- `meson:<name>`: a Meson test (`<name> OK`).
- `e2e:<name>`: an end-to-end test of `tests/e2e/run.py` (`ok   <name>`).
- `fake:<name>`: a unit test of the fake TDLib (`tests/e2e/fake-tdjson`).
- `pack:<check>`: a check of `build-aux/check-packaging.py` (the Meson test
  `check-packaging`, not run by default: `meson test --setup packaging --suite packaging`): the doap file, the Flatpak manifest, the CI image, the
  dependency minimums, leftovers of removed code.
- `removed:<pattern>`: not in the merged code any more (`git grep` finds nothing).

| Commits | Feature or fix | Tests |
| --- | --- | --- |
| `91b84d0e` | Replies chat (#467) | `gtk:chat names and senders in the Replies chat`, `unit:ui::components::avatar::tests::appearance_of_special_chats`, `gtk:message rows: live locations, albums, Replies avatars, Copy Text`, `unit:model::chat::tests::replies_chat_on_both_data_centers`, `gtk:mute bar of the Replies chat`, `gtk:sender labels in the Replies chat`, `gtk:bubble senders in the Replies chat` |
| `afc9555f` `6c79d201` `9c1153d0` | Secret chat style (#625) | `gtk:secret chat style in the chat list`, `gtk:secret chat style in the chat history` |
| `d61f344a` | doap syntax (#572) | `pack:doap is well formed` |
| `d7cfd284` | Old GL renderer in the Flatpak (#631), not forced any more in next | `pack:flatpak lets GTK choose the renderer` |
| `6f2be144` | Dependency updates (#644) | `pack:meson requires the library versions the Rust bindings use`, `meson:clippy` |
| `1e1e3ad7` `eabdee5b` | tdlib-rs and TDLib 1.8.61 | `fake:tests::every_object_parses_as_tdlib_types`, `e2e:chat-list-open-and-send`, `e2e:replies-photos-and-files-are-sent` |
| `aef472b4` | Flatpak builder image in CI | `pack:CI builds with the image of the Flatpak runtime` |
| `c262fb70` `7d2956af` | Session inherits from Adw.Bin | `gtk:/app/drey/paper-plane/ui/session/mod.ui: Session` |
| `55153962` | GNOME 50 runtime | `pack:flatpak runtime is GNOME 50` |
| `7679e134` | Media download settings | `unit:model::media_manager::tests::per_kind_switches`, `unit:model::media_manager::tests::size_limits_are_inclusive`, `unit:model::media_manager::tests::master_switch_disables_everything`, `unit:model::media_manager::tests::settings_schema_has_the_auto_download_keys`, `unit:ui::session::content::message_row::file_status::tests::statuses_of_files`, `e2e:media-replies-reactions-and-permissions`, `e2e:photos-download-on-click-without-auto-download`, `e2e:quits-although-tdlib-hangs-at-exit` |
| `5418fc72` | Running in the background | `gtk:running in the background`, `e2e:runs-in-the-background`, `gtk:notifications are sent at once` |
| `b6522213` | Autoplay videos setting (removed again in `eaa45b1e`) | `removed:should_autoplay_videos`, `pack:the removed autoplay setting left nothing behind` |
| `78359245` | Message loading around the anchor | `unit:model::chat_history_model::tests::unread_chats_are_anchored_at_the_last_read_message`, `unit:model::chat_history_model::tests::new_messages_wait_while_not_at_the_newest`, `unit:model::chat_history_model::tests::new_messages_are_pushed_to_the_front`, `unit:model::chat_history_model::tests::loading_the_last_message_reaches_the_newest`, `unit:model::chat_history_model::tests::loads_fail_without_a_panic_once_the_chat_is_gone`, `e2e:chat-list-open-and-send`, `e2e:sending-reveals-the-message`, `e2e:media-replies-reactions-and-permissions`, `gtk:delayed view report after closing the chat`, `gtk:WebM stickers in the sticker widget`, `e2e:scrolling-loads-older-messages`, `e2e:jump-to-message-and-back-to-the-newest`, `e2e:scroll-down-reaches-the-newest-and-reads-the-chat`, `e2e:mention-button-goes-to-the-unread-mentions`, `unit:ui::session::content::chat_history::tests::scroll_down_always_ends_at_the_newest_message`, `unit:model::chat::tests::the_oldest_unread_mention_is_visited_first`, `e2e:reading-a-topic-resets-its-unread-count`, `unit:ui::session::content::chat_history::tests::messages_viewed_in_a_topic_are_read_in_the_topic`, `e2e:scroll-down-button-is-shown-above-the-bottom`, `e2e:scroll-down-button-follows-new-messages`, `e2e:scroll-down-button-after-switching-chats`, `unit:ui::session::content::chat_history::tests::only_the_bottom_of_the_newest_messages_is_sticky`, `e2e:scroll-down-button-is-hidden-in-a-short-chat`, `unit:ui::session::content::chat_history::tests::the_scroll_down_button_waits_for_the_history_to_be_filled`, `unit:tests::development_builds_have_their_own_accounts`, `unit:model::chat::tests::the_message_cache_holds_messages_weakly`, `unit:model::chat::tests::messages_dropped_from_the_tdlib_cache_are_not_deleted`, `unit:model::chat::tests::requests_after_the_session_is_gone_fail` |
| `eaa45b1e` | Media handling in chat (video rows, photo sizes, minithumbnails, albums) | `gtk:video messages`, `unit:utils::tests::photo_sizes_for_scale_factors`, `gtk:minithumbnail textures`, `unit:model::chat_history_model::tests::album_members_share_one_row`, `unit:ui::session::content::message_row::album_layout::tests::rows_fill_the_width_and_do_not_overlap`, `unit:model::media_album::tests::keeps_members_sorted_and_unique`, `gtk:message rows: live locations, albums, Replies avatars, Copy Text`, `gtk:chat list selection without chats`, `unit:ui::session::content::chat_history_row::tests::album_rows_view_all_members`, `gtk:animations play inline in their tile`, `e2e:gifs-play-and-pause-on-click` |
| `bf97c861` | Meson build fix (TDLib backend, history loading) | `pack:flatpak builds TDLib from source and links it`, `unit:model::chat_history_model::tests::new_messages_wait_while_not_at_the_newest` |
| `16f612cb` | Media viewer | `gtk:media viewer: open an album, close`, `unit:ui::session::content::media_viewer::tests::newer_entries_include_album_members`, `unit:ui::session::content::media_viewer::tests::viewer_items_of_messages`, `gtk:media viewer: paging to older media and navigation` |
| `3ddbaf12` | Playback manager | `gtk:playback manager` |
| `c1eecd89` | Video playback in the media viewer | `gtk:media viewer: open an album, close`, `gtk:media viewer page: video graphics offload`, `gtk:playback manager`, `gtk:media viewer page: video playback` |
| `f966e155` | Voice notes | `unit:ui::components::waveform::tests::decodes_base64_packed_samples`, `gtk:waveform widget`, `unit:ui::session::content::message_row::voice::tests::formats_minutes_and_seconds`, `gtk:voice notes play from their row` |
| `2bfb174c` | Video offloading | `gtk:media viewer page: video graphics offload` |
| `6a1fc081` | WebM stickers with libvpx | `unit:ui::components::webm_animation::tests::decodes_vp9_with_alpha`, `unit:ui::components::webm_animation::tests::decodes_vp8`, `unit:ui::components::webm_animation::tests::non_webm_file_is_reported`, `gtk:WebM stickers in the sticker widget` |
| `18fb29ce` | Message reactions | `unit:model::message_interaction_info::tests::reactions_of_new_messages_and_updates`, `unit:ui::session::content::message_row::reactions::imp::tests::chips_wrap_to_new_rows`, `gtk:reaction picker`, `e2e:media-replies-reactions-and-permissions` |
| `743880f7` | Select and copy text | `gtk:message label text selection`, `gtk:message label lookup for Copy Text`, `gtk:message rows: live locations, albums, Replies avatars, Copy Text`, `unit:utils::tests::emoji_are_shown_in_colour` |
| `ecdbe0b9` `3430fb73` `ffae468a` `dc8fb1cb` `71583b69` | In-tree tdlib-rs, API from the system TDLib schema | `fake:tests::every_object_parses_as_tdlib_types`, `e2e:chat-list-open-and-send` |
| `c7e6d966` `6a322b1f` `36d4c5ef` `4bbbf7ec` | Port to TDLib 1.8.65 | `e2e:chat-list-open-and-send`, `e2e:login-with-phone-number`, `gtk:drafts in the composer`, `unit:strings::tests::live_locations_are_named`, `e2e:search-finds-chats-contacts-and-public-chats`, `e2e:register-a-new-account`, `e2e:replies-photos-and-files-are-sent`, `gtk:sponsored message label` |
| `74f246d0` `345a4e1a` | Unsupported login states do not abort | `unit:model::client_state_auth::tests::unsupported_states_keep_the_current_page`, `e2e:survives-unsupported-auth-state` |
| `2a3fff37` | New clone! syntax | `pack:no clone! of the old syntax`, `meson:clippy` |
| `38bee205` `a32f9599` | Close the TDLib clients before quitting | `e2e:chat-list-open-and-send`, `e2e:login-with-phone-number` |
| `b62f8d7a` `e37f1b81` | Client view on logging out and closing | `gtk:client view while logging out and closing` |
| `73138846` `03905edf` | Test DC sessions apart | `unit:model::client_manager::tests::test_dc_sessions_are_kept_apart` |
| `9baeae5c` `7c7afe80` | Chat history without a patched GTK | `unit:model::reversed_list_model::tests::mirrors_changes_of_the_inner_model`, `e2e:chat-list-open-and-send` |
| `8261f0c9` `1217192b` | Flatpak uses the GTK of the runtime | `pack:flatpak uses the GTK of the runtime` |
| `3e9f575c` `1f2840ca` | Template test | `unit:ui::tests::gtk` |
| `18721f28` `788ffd24` | Login links as buttons | `meson:validate-ui` |
| `b9295d01` `e29b724f` | validate-ui reports link buttons | `meson:validate-ui` |
| `438e5f0c` | MediaDownloadButton registered | `gtk:/app/drey/paper-plane/ui/session/content/message_row/media_download_button.ui: PaplMediaDownloadButton` |
| `52b9fba2` | Merge resolution: secret chat property in next's history, Replies avatar, background vs. close | `gtk:secret chat style in the chat history`, `unit:ui::components::avatar::tests::appearance_of_special_chats`, `gtk:running in the background`, `e2e:chat-list-open-and-send` |

## New features

Zooming photos in the media viewer (buttons, Ctrl+plus/minus/0, pinching,
Ctrl+scrolling, double clicks and taps): `gtk:media viewer page: zooming a
photo`, `gtk:media viewer: zoom buttons and keys`, and the `zoom` mutations
in tests/mutations.py.

Swiping through the media viewer with a touchpad or a finger (the unzoomed
page lets the swipes through to the carousel) and hiding the navigation
buttons once the user swipes, until a mouse moves: `gtk:media viewer: zoom
buttons and keys`, `gtk:media viewer: paging to older media and navigation`,
and the `swipe` mutations in tests/mutations.py. The swipe itself needs a
touchpad or a touch screen and is not covered.

A photo opened from the chat is the one on screen in the media viewer,
whether the carousel is laid out before or after the idle handlers run, it
starts with what the chat shows of it, and is downloaded in its full size
without a click: `gtk:media viewer: the opened photo of an album is the one on
screen`, `gtk:media viewer: paging to older media and navigation`,
`e2e:album-photos-open-as-clicked`,
`e2e:opened-photos-are-downloaded-without-auto-download`, and the
`opened-photo` mutations in tests/mutations.py. Not covered: a swipe while
older media is added, and the end of a failed download.

The chat list is resized by dragging the edge of the chat (a handle at the
left of the content, hidden on a phone), no narrower than before and no wider
than half of the window; the width is kept in the `sidebar-width` setting for
all accounts and restored on the next start, 0 keeping the automatic width:
`gtk:resizable chat list`,
`unit:ui::session::sidebar_resize::tests::widths_stay_between_the_minimum_and_half_of_the_window`,
and the `resizable sidebar` mutations in tests/mutations.py. The drag itself
by a real pointer is not covered.

Ghost mode (a toggle with a ghost in the header of the chat list, kept in
the `ghost-mode` setting for all accounts): viewed messages are not reported
with `viewMessages`, so they stay unread and their senders get no read
receipt; once it is off, the messages viewed from then on are read:
`e2e:ghost-mode-keeps-viewed-messages-unread` and the `ghost mode` mutations in
tests/mutations.py. Ghost mode of one contact (the same toggle in the header of
a private or secret chat, on a phone only in its menu, kept in `ghost-mode-users` by the user): only the
messages of that contact stay unread, also after a restart, the other chats
are read as usual, and groups do not offer it:
`e2e:ghost-mode-of-a-contact-spares-the-other-chats`,
`gtk:ghost mode of a contact: only their chat`,
`unit:ui::session::content::chat_history::tests::ghost_mode_of_a_contact_keeps_the_others`.

Keeping the history of a chat with auto-delete (the "Keep history" switch
next to the auto-delete notice above the composer, kept per chat in the
message archive): its auto-deleting messages are archived, also the ones
already shown and while `keep-deleted-messages` is off, so they stay in the
chat marked as deleted, and the notice says so:
`e2e:keep-history-keeps-auto-deleted-messages`,
`unit:model::chat::tests::kept_history_keeps_auto_deleted_messages`,
`unit:model::message_archive::tests::kept_chats_are_archived_while_disabled`,
`unit:model::message_archive::tests::kept_chats_are_saved_and_survive_clearing`
and the `keep history` mutations in tests/mutations.py.

Saving files to disk: "Save As…" in the message menu (photos, videos, GIFs,
documents, audio, voice and video notes; in an album the tile the menu was
opened on) and in the media viewer (a button in the header, Ctrl+S, the menu
of a right click or a long press): `gtk:media viewer: save the displayed
item`, `unit:ui::session::content::save_media::tests::documents_keep_their_name`,
`unit:ui::session::content::save_media::tests::photos_get_a_name_from_the_date`,
`unit:ui::session::content::save_media::tests::text_has_nothing_to_save`. The
file dialog and the copy are not covered.

Creating groups and channels from the main menu (the members are chosen among
the contacts, a channel gets a description; the new chat is opened, and the
members whose privacy settings keep them out are named in a toast):
`e2e:new-group-and-channel`, `gtk:new group and channel dialog`,
`unit:ui::session::new_chat_dialog::tests::titles_of_new_chats`, and the
`new-chat` mutations in tests/mutations.py. Adding a photo to the new chat and
creating public chats (with a username) are not implemented yet.

Mentions in forum topics (fix/topic-mentions): the topic list marks the topic
of an unread mention of the chat even when the server reports no mentions in
the topics (TDLib replaces a topic with the one the server sends, and its
count may lag behind the one of the chat), as the mentions found by a search
of the chat tell their topic; reading the mention unmarks the topic:
`e2e:topic-mentions-are-found-when-the-server-lags`,
`unit:model::forum_topic::tests::found_mentions_mark_topics_whose_count_lags`,
and the `topic-mentions` mutations in tests/mutations.py.

Opening a chat found by the search (fix/search-open-chat): a tap on a
result closes the search, selects the found chat and shows it, also on a
phone, where the chat list and the chat are not side by side; a contact
without a chat gets its private chat created and opened:
`e2e:search-opens-the-found-chat`, and the `search-open` mutations in
tests/mutations.py.

Opening a chat from the contacts window (fix/contacts-open-chat), as from
the search: the window closes, and the chosen chat is selected and shown,
also on a phone; a contact without a chat gets its private chat created:
`e2e:contacts-open-the-chosen-chat`, and the `contacts-open` mutation in
tests/mutations.py.

The search in the open chat (feature/chat-search): Ctrl+F or the button of
the header puts a query in the place of the title, the found messages take the
place of the history, and a result is shown in the history with its number
among them; the keys step through them, Escape goes back to the results and
then to where the history was; in a forum only the open topic is searched, and
another chat or topic ends the search: `e2e:search-in-the-open-chat`; the
count, exact once everything is loaded, `gtk:chat search: the count and the
steps through the results`; the text around the match
`unit:ui::session::content::chat_search::tests::matches_are_starts_of_words_in_any_case`,
`unit:ui::session::content::chat_search::tests::snippets_start_near_the_match_and_are_escaped`;
and the `chat-search` mutations in tests/mutations.py. The search of secret
chats (`searchSecretMessages`) is not covered: the fake has no secret chats.

Hotkeys for the main actions (feature/keyboard-hotkeys), changed in
`hotkeys.toml` of the configuration directory, which is read again when it is
saved, and shown in the shortcuts dialog as they are in force: reading the
file `unit:hotkeys::tests::the_file_replaces_the_defaults_of_its_entries`,
`unit:hotkeys::tests::wrong_entries_are_warned_about_and_keep_their_defaults`,
`unit:hotkeys::tests::defaults_do_not_clash_within_a_group`; the controllers
and the dialog following the file `gtk:hotkeys: the controllers and the dialog
follow the bindings`; the chat list, the composer, the focused message and a
changed file in the running application, also a key for Ghost mode, which has
none by default, `e2e:hotkeys-follow-the-config-file`
(through `auto-hotkey`, which runs a key through the same controllers, as
there is no keyboard to type with); the moves in the chat list
`unit:ui::session::sidebar::chat_list::tests::next_position_skips_unwanted_items`;
and the `hotkeys` mutations in tests/mutations.py. The keys themselves (the
order of the controllers and the text views, Shift+Tab) were checked with
xdotool under Xvfb; Saved Messages (Ctrl+0) needs the chat with oneself,
which the fake does not have.

The arrows in the folders and the chats of the sidebar
(feature/folder-arrow-navigation): they show the next and the previous folder,
go from the folders to the chats and back as they lie on the screen, and move
along the chats without opening them:
`e2e:arrows-move-between-folders-and-chats`, and the `folder-arrows` mutations
in tests/mutations.py. Right-to-left layouts are not covered.

The keys of the composer that move in the history
(feature/composer-keyboard-navigation): Page Up and Page Down scroll it, Up
and Down edit the previous and the next own message, without losing a changed
text or the draft, Ctrl+Up and Ctrl+Down move the focus by one message:
`e2e:composer-keys-move-in-the-history`,
`unit:ui::session::content::chat_history::tests::edits_go_through_the_own_messages_in_order`,
and the `composer-keys` mutations in tests/mutations.py.

A click or a tap on the avatar of a sender in a group opens their profile
(feature/avatar-opens-profile), a user's in their private chat, created first
if needed: `e2e:avatar-opens-the-profile-of-the-sender`, and the
`avatar-profile` mutation in tests/mutations.py.

The members of a group in its profile (feature/group-admin), the first tab,
with their roles (`members::tests::roles`, `the_owner_comes_first`), searched
by TDLib in a supergroup; what the user may do with each of them from their own
rights (`rights_of_the_owner_and_of_admins`,
`members_may_only_invite_if_the_group_allows_it`, `actions_on_members`,
`new_admins_cannot_promote`); the owner makes an admin, dismisses them,
removes a member, manages the invite links and the approval of new members,
and a click opens the profile of a member:
`e2e:group-members-and-management`; a member can do none of it:
`e2e:group-members-without-admin-rights`; and the `member-actions-self`,
`new-admin-promotes` and `members-tab-first` mutations in tests/mutations.py.

The owner makes a group public with a link and private without one
(feature/group-admin): what is typed or pasted is taken as a username
(`members::tests::usernames_are_taken_from_links`), a taken or a wrong one is
refused with the reason (`only_a_free_username_is_accepted`) before anything
changes, a basic group becomes a supergroup, opened in its place:
`e2e:group-made-public-and-private`, and the `username-checked-first` and
`upgraded-group-opens` mutations in tests/mutations.py.

The profile of another user has a Message button and a menu, as in Telegram
Desktop (feature/profile-message-block-spam): the button opens their chat in
place of the profiles and is hidden in the profile opened from that chat;
the menu blocks them after a confirmation and unblocks them
(`setMessageSenderBlockList`, its items following `updateChatBlockList`),
and reports their chat as spam after a confirmation, with the reason the
server asks for (`reportChat`): `e2e:profile-message-block-and-report-spam`,
and the `profile-message-button` and `block-confirmed` mutations in
tests/mutations.py.

Selectable text of the single selected message (a read-only GtkTextView that
replaces the label): `label::tests::links_to_spans` and the gtk checks `message
text view: swap, read-only and focus`, `links keep their targets`, `same height
as the label`, `selection is copied`, `selection mode: only the single selected
message gets a text view`, and the `selection text` mutations. Touch handles, the
magnifier and the long press that selects a word need a touch screen and are not
covered.

Forwarding with a chat picker: `model::chat::tests::forwarding_is_split_into_sorted_chunks`
and the gtk checks `chat picker: lists and filters the main chat list`, `chat
picker: activating a row emits chat-picked` and `selection mode: forward is
enabled only while selecting`, plus the `forward` mutations. The TDLib round
trip of `forwardMessages` is covered by the end-to-end test of the selection
mode.

"Forward" in the menu of a message (and its key) forwards that message alone:
it is selected while the chat is picked and the selection ends with the
picker. The gtk check `forward of one message: its selection ends with the
chat picker` and the `forward one message` mutations.

The Saved Messages in the chat picker (first in the list wherever they are in
the chat list, listed from no chat list too, found by "Saved Messages" and by
the name of the user): the gtk checks `chat picker: the Saved Messages lead
and are found by their name` and `chat picker: the Saved Messages are listed
from no chat list too`, plus the `forward: the Saved Messages …` mutations.
"Save to Saved Messages" in the menu of a message forwards it to the chat of
the user with themselves without the picker and without a selection: the
end-to-end test `save-to-saved-messages` (the `forwardMessages` request, and
`createPrivateChat` asked once for the chat TDLib has not told about) and the
`save to Saved Messages` mutations. Not covered: that the menu hides the item
in the Saved Messages themselves and while selecting, the refusal of a message
that can not be forwarded, and the toasts.

The search of the chat picker finds chats as the chat search does, through
one shared helper (`src/search.rs`): in any case, without diacritics (`ё` is
`е`), and typed in the other keyboard layout ("ghbdtn" finds "привет",
"руддщ" finds "hello"). The sidebar search, which asks TDLib (TDLib ignores
the case and the diacritics but not the layout), also asks for the query in
the other layout: `unit:search::tests::other_layout_swaps_latin_and_cyrillic_keys`,
`unit:search::tests::normalize_ignores_case_and_diacritics`,
`unit:search::tests::query_finds_names_in_any_case_and_layout`, `gtk:chat
picker: finds chats as the chat search does (case, layout, ё)`,
`e2e:search-finds-chats-in-the-other-layout`, and the `chat search`, `chat
picker` and `sidebar search` mutations in tests/mutations.py. TDLib's
phonetic transliteration ("privet" finds "привет") is only in the sidebar
search: the picker filters its list itself and does not ask TDLib.

Sending files with the attach button, a drop or a paste (any files, several
at once, videos and audio files, albums, the caption on the first message):
`unit:ui::session::content::send_media_window::tests::files_are_sent_as_their_kind`,
`…::big_images_are_not_photos`, `…::files_are_grouped_into_albums`,
`…::caption_goes_with_the_first_message` and
`e2e:replies-photos-and-files-are-sent`, plus the `send files` mutations. The
file dialog, the drop, the clipboard, the reading of the metadata of a video
with GStreamer and the round trip of `sendMessageAlbum` are not covered.

"Copy" in the menu of the media viewer:
`unit:ui::session::content::save_media::tests::copied_photos_are_an_image_and_a_file`
and the gtk check `media viewer: save the displayed item`. The download and
the clipboard of the display are not covered.

The archive in the primary menu instead of the title of the chat list, with
the number of its unread chats and only while it has chats:
`gtk:archive in the primary menu while it has chats`. Opening the archive
from the menu is not covered.

Editing folders: a dialog to create a folder ("New Folder" in the primary
menu) or edit one ("Edit…" in the menu of its tab) with its name, icon,
included chat types and chats, and excluded chats; "Add to Folder" in the
menu of a chat, a checked item per folder that adds the chat or excludes it:
`gtk:chat folder editor: a new folder needs a name and chats`,
`gtk:chat folder editor: included and excluded chats`,
`gtk:add to folder in the menu of a chat` and
`unit:model::chat_list::folder_tests::chats_are_added_to_and_removed_from_folders`.
The round trips of `getChatFolder`, `editChatFolder` and `createChatFolder`
are not covered: the fake TDLib does not have them.

Selecting messages (a long press on touch, the Select item of the message
menu, Ctrl+click, Esc or Cancel to leave, an album row selecting all its
members) and the selection bar with Reply (only for one message), Copy
("[HH:MM] Sender: text" per line, oldest first), Forward (through the chat
picker) and Delete (for everyone only if every message allows it): the unit
tests `message_selection::tests::toggle_adds_and_removes_groups` and
`formats_copied_lines`, the gtk checks `selection mode: header, action bar and
reply visibility`, `copy`, `album rows select all members`, `the Select item of
the message menu`, `mapped rows follow the selection and recycling`, `row check
mark follows recycling`, `deleted messages leave the selection`, `only the
single selected message gets a text view` and `forward is enabled only while
selecting`. The end-to-end tests `selection-copy-and-reply`, `selection-delete`
and `selection-forward` drive the selection through the automation bridge
against the fake TDLib: the header and bottom bar, the copied text, the single
message's text view, the `deleteMessages` request with its `revoke` flag, the
delete options from `getMessageProperties` (message 2 of the scenario can not be
deleted for everyone) and the `forwardMessages` request with its chats, ids and
`send_copy`. The `selection:` mutations in tests/mutations.py cover each of
these behaviours. The gesture wiring is driven by emitting the signals of the
row's gestures (`selection mode: taps, long press and the Select item of a row`):
a tap toggles in the mode and not outside it, claims the sequence so that links
and media do not activate, and a double click with a mouse claims without
toggling; a long press starts the mode; a selected message has no Select item;
links of a label are out of the way while selecting. The Escape shortcut and its
being disabled without a selection and behind the picker (`Escape leaves it`),
Reply needing a writable chat (`Reply needs a chat that can be written to`), the
Forward refusal for messages that can not be forwarded, the guard against a second
picker while the properties load and the picker closing (`Forward refuses, guards
and cancels`), the delete dialog's responses (`chat_history::tests`) and its
snapshot guard (`delete follows the choice for the same selection`) are covered
too, as is acting only on selected messages that are still known. Not covered: a
real touch (every tap toggling, claiming only on release, the scrolling that wins
over a tap; `message_row::tests::taps_toggle_every_time` covers the decision
only), Ctrl+click (no event state can be emitted), the AlertDialog and the
`GtkLabel` link claiming the touch outside selection mode (a long press or a drag
that starts on a link), the map of a location or venue opening on release, going
back on a phone leaving the mode, the picker not raising the on-screen keyboard
and the narrow layout of the action bar. Touch handles and scrolling need a touch
screen. The fake orders forwarded messages as a
pending `updateNewMessage` followed by `updateMessageSendSucceeded`, which is
inferred and not checked against TDLib.

Reactions of every type and the menu that a tap opens (as in Telegram for
phones). Chips under a message show emoji, custom emoji (their sticker,
fetched with `getCustomEmojiStickers` and cached) and the paid reaction (a
star that only shows the count; a tap on it goes to the message). The picker
of all reactions offers the top, recent and popular reactions with custom
emoji, never the paid one. A tap on a message (outside buttons, media and
anything else with its own click gesture, and not in the selection mode or as
the second tap of a double tap) opens the message menu, whose first row holds
the first six reactions and a button that opens the picker of all at the
same place. Covered by the unit tests
`model::message::reaction_tests::available_reactions_include_the_popular_ones_once`
and `reaction_keys_round_trip`, the gtk checks `reaction picker`, `reaction
pictures`, `quick reactions of the message menu`, `message menu: taps on
clickable parts are theirs` and `message menu: a tap opens it, except on
buttons and while selecting`, and the end-to-end test
`media-replies-reactions-and-permissions` (custom emoji and paid chips, a custom
emoji sent as one, a paid one never sent, the menu with its reactions rendered to
`message-menu.png`), plus the `reactions:` and `tap menu:` mutations. Not
covered: a real touch (the tap gesture is touch-only and driven by its signal),
the scrolling drag cancelling the tap, the sticker of a custom emoji from a real
TDLib (the fake has none, so the picture stays empty) and the narrow layout of
the menu on a phone.

Replying with a quote of the selected text ("Reply with Quote" in the menu of a
message): `unit:ui::session::content::message_row::quote::tests::position_is_in_utf16_code_units`,
`white_space_around_is_left_out`, `selection_ends_with_the_text`,
`formatting_is_cut_to_the_quote` and `long_quotes_are_refused`,
`gtk:message menu: reply with a quote of the selected text`,
`gtk:the composer keeps the quote of a reply` and `e2e:reply-with-quote`, with
the `quote:` mutations. Not covered: selecting with a real pointer, and the
check of the quote by Telegram.

Links in messages (mentions are links, nested formatting, the menu items that
copy a link, a username, an email address or a phone number):
`unit:utils::tests::mentions_are_links`, `unit:utils::tests::entities_are_nested`,
`unit:rich_message::tests::mentions_are_links`,
`unit:ui::session::content::telegram_link::tests::mentions_of_users`,
`unit:ui::session::content::message_row::message_link::tests::links_are_copied_by_their_kind`,
`gtk:message menu: copy the link it was opened on`,
`gtk:message text view: same height as the label` (the link under the pointer)
and `e2e:links-and-tables`, with the `links:` mutations. Not covered: a real
right click, and opening the chat of a mention (the fake TDLib has no
`getInternalLinkType`).

Tables of rich messages (widgets that wrap their cells, then scroll):
`unit:rich_message::tests::tables_are_parts_of_their_own`,
`unit:ui::session::content::message_row::rich_table::tests::spanning_cells_push_the_others_aside`,
`gtk:rich table: cells wrap, then the table scrolls`,
`gtk:message rows: tables of rich messages` and `e2e:links-and-tables`.

Rich messages (`messageRichMessage`: the blocks rendered as Pango markup in the
text bubble, plain text in the chat list, replies and notifications):
`unit:rich_message::tests::paragraphs_are_formatted_and_escaped`,
`unit:rich_message::tests::partial_messages_end_with_an_ellipsis`,
`unit:rich_message::tests::links_are_escaped`,
`unit:rich_message::tests::lists_are_numbered_and_nested`,
`unit:rich_message::tests::quotes_prefix_each_line`,
`unit:rich_message::tests::table_columns_are_aligned`,
`unit:rich_message::tests::markup_is_valid_pango`,
`unit:strings::tests::rich_messages_are_shown_as_plain_text`, and the
`rich message:` mutations. Not covered: fetching the full message of a partial
one (`getFullRichMessage`, the fake TDLib has no rich messages) and the bubble
in a running application.

The composer (fix/composer-input): an opened chat or forum topic puts the
cursor into it; a long text grows it a line at a time, the text filling it
from the top edge to the bottom one (GTK kept the scroll of a text view
resized during its scroll animation, so the text hid under the top edge above
an empty strip), and once it is at its highest the text is scrolled to the
cursor; a long press on a touchscreen opens the menu of the text (paste,
emoji...): `e2e:composer-grows-with-the-text`,
`e2e:composer-menu-on-long-press`,
`unit:ui::components::message_entry::tests::the_scroll_range_is_stale_unless_it_is_the_height`,
and the `fix/composer-input` mutations in tests/mutations.py. The long press
itself needs a touchscreen; the tests open the menu as its handler does.

Scrolling up on a touchscreen (fix/mobile-chat-scroll-jank): older messages
are requested 4 viewport heights ahead and inserted only once no finger is on
the screen and the kinetic scroll stopped, as a touch drag and the kinetic
scroll of `GtkScrolledWindow` overwrite the shift with which the list view
keeps the visible messages in place, and the view jumped by the height of the
inserted messages; a scroll away from the bottom during such a load is not
missed: `unit:ui::session::content::chat_history::tests::scroll_settles_without_fingers_and_movement`,
`e2e:scrolling-loads-older-messages`,
`e2e:scroll-down-button-follows-new-messages`, and the
`fix/mobile-chat-scroll-jank` mutations in tests/mutations.py. The jump itself
needs a touchscreen (or a touchpad fling), which the tests do not have.

The touchscreen scrolls by the chat history's own drag and fling, which move
the position by their own change only, instead of `GtkScrolledWindow`, whose
absolute positions also overwrote the shifts of the list view as the
estimated heights of rows out of view changed, and the view jumped by up to
hundreds of pixels on nearly every frame. At the very top, the row below the
day divider is made the one the list view keeps in place, as the insertion of
older messages of the same day replaces the divider. The fling decelerates as
in GTK: `unit:ui::session::content::chat_history::tests::fling_decelerates`
and its mutation. The drag, the fling and the top divider need a touchscreen
and were checked on a phone (mobix) with a trace of the scroll position.

New messages after the view got lower (fix/follow-new-messages): a reply, a
composer of several lines or a lower window makes the history lower, and the
list view moves its position short of the bottom, which was taken for a scroll
of the user, so that the new messages were no longer scrolled into view. The
view now stays at the bottom, and above it where it is, with the new messages
counted on the scroll-down button:
`e2e:new-messages-are-followed-after-the-view-shrinks` and its mutation.

Pinned messages: "Pin" and "Unpin" in the menu of a message (for both sides
of a private chat or with a notification in a group, as chosen), the bar above
the history with the pinned message above the screen, its click that shows
that message and then the next older one, and the list of all pinned ones to
jump to one or unpin them: `e2e:pinned-messages`. Forums, whose topics have
their own pinned messages, have no bar yet.

Autoplay of GIFs (fix/gif-preview-autoplay, the `autoplay-animations`
setting, on by default): a GIF plays muted and looping once it is downloaded
and visible, and a click pauses it: `e2e:gifs-autoplay`;
`e2e:gifs-play-and-pause-on-click` runs with autoplay off. A GIF whose
thumbnail is missing or could not be downloaded is previewed by the first
frame of its video: `e2e:gifs-without-a-thumbnail-show-their-first-frame`.

Unread counters (fix/unread-counters): the counter of a chat list (a folder,
the archive in the menu, the account in the switcher) is the number of its
chats that show a badge, counted by the list itself and not taken from
`updateUnreadChatCount`, which counts a forum by the unread count of the chat
and not by the one of its topics that the row shows; the badge of a forum is
the sum of its topics, whose list is always loaded to its end (the end is
told by the total count, an empty page or a page that repeats topics), also
after an error, without a request for each topic that TDLib announces, and
again when TDLib skipped messages:
`e2e:folder-counter-is-explained-by-its-rows`,
`e2e:forum-badge-is-the-sum-of-its-topics`,
`e2e:forum-badge-survives-a-failed-topic-load`,
`e2e:forum-topics-load-without-a-request-per-topic`,
`unit:model::chat_list::tests::the_counter_is_the_number_of_chats_with_a_badge`,
`unit:model::chat_list::tests::a_chat_that_leaves_a_list_it_is_not_in_is_not_added`,
`unit:model::forum_topic::tests::announced_topics_of_a_running_request_are_not_fetched_again`,
`unit:model::forum_topic::tests::the_topics_end_without_an_empty_page`,
`unit:model::forum_topic::tests::a_flood_wait_tells_when_to_try_again`,
`gtk` (the archive in the primary menu, and the badge of a row, which goes
away when the chat is read on another device), and the `unread-counters`
mutations in tests/mutations.py. The fake TDLib pages the topics, announces them and
counts the unread chats of the folders as TDLib does.

A history that does not fill the view (fix/chat-history-vanishes): TDLib
answers getChatHistory with as many messages as it likes, with the few it has
in memory of a chat that was closed for a while. A chat opened at its unread
messages, or at a message jumped to, made one request around that message and
loaded more only on a scroll, so a short answer left it with the three or so
messages of that answer for good: they fill no view, nothing can be scrolled.
Now the state of the view decides (`wanted_load`), on every change of the
scroll position, of the height of the list and of the view and after every
load, until TDLib answers that there is nothing more; and the tasks that load
a history leave the view alone once another history is shown:
`e2e:history-is-filled-whatever-the-way-back` (the fake answers the first
request of an opened chat with three messages and every request late:
`history_first_page`, `history_delay_ms`),
`unit:ui::session::content::chat_history::tests::a_history_that_does_not_fill_the_view_loads_more`,
`unit:ui::session::content::chat_history::tests::a_long_history_loads_more_near_its_ends`.
What TDLib itself answers in each state of its database is not covered: the
fake only shortens the first answer.

The tools of the MCP server (feature/mcp-tools): folders, pages of chats and
topics, unread messages, search by kind and time in one and in all chats,
messages by link, files in both directions, transcripts, forwarding, votes,
reactions, reading and drafts: `e2e:mcp-tools`. Private files are not sent:
`unit:mcp::media::tests::private_files_are_not_sent`,
`unit:mcp::media::tests::links_to_private_files_are_not_sent`. Who can send
messages, times and pages: `unit:mcp::tools::tests::who_can_send_messages`,
`unit:mcp::tools::tests::times_are_dates_with_or_without_a_time`,
`unit:mcp::tools::tests::topic_offsets_survive_a_round_trip`,
`unit:mcp::tools::tests::message_ids_are_given_once`,
`unit:mcp::tools::tests::writing_tools_are_marked`, and the `mcp-tools`
mutations in tests/mutations.py. Not covered: a download or an upload that
takes longer than the answer, and videos and audio files sent.

Transcripts of voice notes (feature/voice-transcripts): a button on the voice
notes that Telegram can transcribe for the user:
`e2e:voice-notes-are-transcribed`,
`unit:ui::session::content::message_row::voice::tests::transcripts_are_partial_until_they_are_done`,
`gtk:voice notes play from their row` (a transcript does not end a download),
and the `voice-transcripts` mutation in tests/mutations.py.

Speech recognized on this computer (feature/speech-recognition):
`e2e:speech-is-recognized-on-this-computer` (with a fixed text),
`unit:speech::store::tests::models_are_downloaded_checked_and_unpacked`,
`unit:speech::catalog::tests::the_catalog_is_complete`,
`unit:speech::catalog::tests::the_model_follows_the_locale`,
`unit:speech::audio::tests::files_are_resampled_to_16_khz_mono`,
`unit:speech::audio::tests::a_file_without_audio_is_an_error`,
`unit:speech::engine::tests::words_are_joined_as_the_language_does`,
`unit:speech::engine::tests::a_guessed_language_gives_way_to_the_one_of_the_user`,
`unit:speech::engine::tests::the_open_words_of_a_dictation_are_replaced`,
`gtk:a dictation replaces only its own text`, `gtk:voice notes play from their
row` (the transcript made here), and the `speech` mutations in
tests/mutations.py. The models are not in the repository, so
`unit:speech::engine::tests::real_speech_is_recognized` does nothing unless it
is told where they are. Not covered: the microphone itself.

Gifts in the chat history and in the profiles of users (feature/gifts):
`e2e:gifts-in-the-chat-and-the-profile`,
`unit:ui::session::content::gift::tests::rarity_is_in_percent`,
`unit:ui::session::content::gift::tests::premium_lasts_months_or_days`,
`unit:ui::session::content::gift::tests::received_gifts_are_described`,
`unit:strings::gift_tests::messages_with_gifts_are_described`,
`gtk:gifts show their backdrop and details`, and the `gifts` mutations in
tests/mutations.py. Not covered: the stickers of real gifts.

The pages of the preferences (feature/preferences-pages): the tabs at the top
and on a phone at the bottom, and the page of the MCP server:
`e2e:preferences-pages`, with the `preferences` mutation.

## Known gaps

None. The behaviour that the independent review of 2026-11-20 found untested is
tested since 2026-11-22 (the rows above), and every such test has a mutation.
Writing the tests found and fixed four bugs: the media viewer showed the
previous button at its oldest item, the first click on an animation did not
play it, the mute and loop settings of a stream closed by a previous
playback were lost (animations in the viewer stopped looping), and model
requests started after quitting panicked.

Notes:

- The hang that `libc::_exit` after the application run avoids (7679e134)
  is reproduced by the fake TDLib (`hang_at_exit`: an `atexit` handler that
  never returns, as the static destructors of libtdjson can):
  `quits-although-tdlib-hangs-at-exit` quits with exit code 0, and with
  `std::process::exit` instead it hangs (the mutation is caught).
- The model constructors and update handlers call `session_()`
  synchronously, without an `await` in between, while the session handles
  its updates, so they cannot outlive it; the tests that build messages,
  forwards and replies run them. The asynchronous requests, which can, are
  checked (`requests_after_the_session_is_gone_fail`).
- GTK prints a GStreamer critical (`g_object_unref` on a NULL player) when a
  `GtkMediaFile` is closed while it is still preparing; this is in GTK, the
  tests wait until the stream plays before stopping it.
