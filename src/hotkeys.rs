//! The keyboard shortcuts of the application.
//!
//! Every hotkey has an id, the GAction it activates and default keys. The
//! user changes the keys in `hotkeys.toml` in the configuration directory
//! (`~/.config/paper-plane/hotkeys.toml`), whose entries replace the
//! defaults of their ids:
//!
//! ```toml
//! "chat-action-bar.select-file" = ["<Control>o", "<Control><Shift>a"]
//! "session.show-contacts" = []   # no key
//! sidebar.next-chat = "<Alt>j"   # a dotted key, a single key
//! ```
//!
//! The keys are written as GTK accelerators (`gtk_accelerator_parse`). The
//! file is read again whenever it changes, and the shortcuts dialog shows the
//! keys in force.
//!
//! The widgets that own the actions attach a shortcut controller of their
//! group of hotkeys with [`attach`]; its shortcuts are replaced when the
//! file changes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gettextrs::pgettext;
use glib::translate::from_glib;
use glib::translate::from_glib_full;
use glib::translate::IntoGlib;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

/// The context of the titles of the hotkeys in the translations.
const CONTEXT: &str = "shortcut window";

/// Marks a title for translation, which is translated where it is shown.
#[allow(non_snake_case)]
const fn NC_(_context: &str, title: &'static str) -> &'static str {
    title
}

/// The sections of the shortcuts dialog, in their order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    General,
    ChatList,
    Chat,
    Composer,
    Message,
    Selection,
    MediaViewer,
    Map,
    MiniApp,
}

impl Section {
    pub(crate) const ALL: [Section; 9] = [
        Section::General,
        Section::ChatList,
        Section::Chat,
        Section::Composer,
        Section::Message,
        Section::Selection,
        Section::MediaViewer,
        Section::Map,
        Section::MiniApp,
    ];

    pub(crate) fn title(self) -> String {
        let title = match self {
            Section::General => NC_("shortcut window", "General"),
            Section::ChatList => NC_("shortcut window", "Chat List"),
            Section::Chat => NC_("shortcut window", "Chat"),
            Section::Composer => NC_("shortcut window", "Message Composer"),
            Section::Message => NC_("shortcut window", "Focused Message"),
            Section::Selection => NC_("shortcut window", "Selected Messages"),
            Section::MediaViewer => NC_("shortcut window", "Media Viewer"),
            Section::Map => NC_("shortcut window", "Map"),
            Section::MiniApp => NC_("shortcut window", "Mini App"),
        };
        pgettext(CONTEXT, title)
    }
}

/// Which shortcut controller handles a hotkey, see [`attach`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    /// Accelerators of the application: `app.*` and `window.*`.
    App,
    /// The session: its actions and the chat list, before the focused widget.
    Session,
    /// The session, when the focused widget did not handle the key.
    SessionLocal,
    /// The folders and the chats of the sidebar, when they have the focus.
    Sidebar,
    /// The open chat, before the focused widget.
    Chat,
    /// The composer, when it has the focus.
    Composer,
    /// The message of the history that has the focus.
    Message,
    /// The selected messages of the history.
    Selection,
    MediaViewer,
    Map,
    MiniApp,
}

/// A hotkey: an action and its default keys.
#[derive(Debug)]
pub(crate) struct Hotkey {
    /// The name in `hotkeys.toml`.
    pub(crate) id: &'static str,
    /// The detailed name of the action, with the prefix of its group.
    pub(crate) action: &'static str,
    /// The parameter of the action.
    pub(crate) arg: Option<i32>,
    pub(crate) group: Group,
    pub(crate) section: Section,
    title: &'static str,
    pub(crate) defaults: &'static [&'static str],
}

impl Hotkey {
    pub(crate) fn title(&self) -> String {
        pgettext(CONTEXT, self.title)
    }
}

const fn hotkey(
    id: &'static str,
    group: Group,
    section: Section,
    title: &'static str,
    defaults: &'static [&'static str],
) -> Hotkey {
    Hotkey {
        id,
        action: id,
        arg: None,
        group,
        section,
        title,
        defaults,
    }
}

const fn select_chat(n: i32, id: &'static str, defaults: &'static [&'static str]) -> Hotkey {
    Hotkey {
        id,
        action: "sidebar.select-chat",
        arg: Some(n),
        group: Group::Session,
        section: Section::ChatList,
        title: SELECT_CHAT_TITLE,
        defaults,
    }
}

/// The title of the hotkeys that open the chats 1 to 9, which the shortcuts
/// dialog shows as one row.
const SELECT_CHAT_TITLE: &str = NC_("shortcut window", "Open Chat 1…9");

use Group as G;
use Section as S;

/// All the hotkeys, in the order of the shortcuts dialog.
pub(crate) static HOTKEYS: &[Hotkey] = &[
    // General
    hotkey(
        "app.shortcuts",
        G::App,
        S::General,
        NC_("shortcut window", "Show Shortcuts"),
        &["<Control>question"],
    ),
    hotkey(
        "app.quit",
        G::App,
        S::General,
        NC_("shortcut window", "Quit"),
        &["<Control>q"],
    ),
    hotkey(
        "window.close",
        G::App,
        S::General,
        NC_("shortcut window", "Close Window"),
        &["<Control>w"],
    ),
    hotkey(
        "session.show-preferences",
        G::Session,
        S::General,
        NC_("shortcut window", "Preferences"),
        &["<Control>comma"],
    ),
    hotkey(
        "session.show-contacts",
        G::Session,
        S::General,
        NC_("shortcut window", "Contacts"),
        &["<Control><Shift>c"],
    ),
    hotkey(
        "session.new-group",
        G::Session,
        S::General,
        NC_("shortcut window", "New Group"),
        &["<Control>n"],
    ),
    hotkey(
        "session.new-channel",
        G::Session,
        S::General,
        NC_("shortcut window", "New Channel"),
        &["<Control><Shift>n"],
    ),
    hotkey(
        "sidebar.show-sessions",
        G::Session,
        S::General,
        NC_("shortcut window", "Accounts"),
        &["<Control><Shift>a"],
    ),
    hotkey(
        "app.ghost-mode",
        G::App,
        S::General,
        NC_("shortcut window", "Ghost Mode (Read Without Receipts)"),
        &[],
    ),
    // Chat list
    hotkey(
        "session.begin-chats-search",
        G::Session,
        S::ChatList,
        NC_("shortcut window", "Search Chats"),
        &["<Control><Shift>f"],
    ),
    hotkey(
        "sidebar.next-chat",
        G::Session,
        S::ChatList,
        NC_("shortcut window", "Next Chat"),
        &["<Control>Tab", "<Alt>Down"],
    ),
    hotkey(
        "sidebar.prev-chat",
        G::Session,
        S::ChatList,
        NC_("shortcut window", "Previous Chat"),
        &["<Control><Shift>Tab", "<Alt>Up"],
    ),
    hotkey(
        "sidebar.next-unread-chat",
        G::Session,
        S::ChatList,
        NC_("shortcut window", "Next Unread Chat"),
        &["<Alt><Shift>Down"],
    ),
    hotkey(
        "sidebar.prev-unread-chat",
        G::Session,
        S::ChatList,
        NC_("shortcut window", "Previous Unread Chat"),
        &["<Alt><Shift>Up"],
    ),
    select_chat(1, "sidebar.select-chat-1", &["<Control>1"]),
    select_chat(2, "sidebar.select-chat-2", &["<Control>2"]),
    select_chat(3, "sidebar.select-chat-3", &["<Control>3"]),
    select_chat(4, "sidebar.select-chat-4", &["<Control>4"]),
    select_chat(5, "sidebar.select-chat-5", &["<Control>5"]),
    select_chat(6, "sidebar.select-chat-6", &["<Control>6"]),
    select_chat(7, "sidebar.select-chat-7", &["<Control>7"]),
    select_chat(8, "sidebar.select-chat-8", &["<Control>8"]),
    select_chat(9, "sidebar.select-chat-9", &["<Control>9"]),
    hotkey(
        "session.open-saved-messages",
        G::Session,
        S::ChatList,
        NC_("shortcut window", "Saved Messages"),
        &["<Control>0"],
    ),
    hotkey(
        "sidebar.show-archived-chats",
        G::Session,
        S::ChatList,
        NC_("shortcut window", "Archived Chats"),
        &["<Control><Shift>e"],
    ),
    hotkey(
        "sidebar.next-folder",
        G::Session,
        S::ChatList,
        NC_("shortcut window", "Next Folder"),
        &["<Control>Page_Down"],
    ),
    hotkey(
        "sidebar.prev-folder",
        G::Session,
        S::ChatList,
        NC_("shortcut window", "Previous Folder"),
        &["<Control>Page_Up"],
    ),
    // Handled by the sidebar, without actions: what they do depends on
    // where the folders are.
    hotkey(
        "sidebar.focus-up",
        G::Sidebar,
        S::ChatList,
        NC_("shortcut window", "Go to the Folder or Chat Above"),
        &["Up"],
    ),
    hotkey(
        "sidebar.focus-down",
        G::Sidebar,
        S::ChatList,
        NC_("shortcut window", "Go to the Folder or Chat Below"),
        &["Down"],
    ),
    hotkey(
        "sidebar.focus-left",
        G::Sidebar,
        S::ChatList,
        NC_("shortcut window", "Go to the Folder or Chat on the Left"),
        &["Left"],
    ),
    hotkey(
        "sidebar.focus-right",
        G::Sidebar,
        S::ChatList,
        NC_("shortcut window", "Go to the Folder or Chat on the Right"),
        &["Right"],
    ),
    hotkey(
        "sidebar.toggle-pin",
        G::Session,
        S::ChatList,
        NC_("shortcut window", "Pin or Unpin the Chat"),
        &["<Control><Shift>p"],
    ),
    hotkey(
        "sidebar.toggle-archive",
        G::Session,
        S::ChatList,
        NC_("shortcut window", "Archive or Unarchive the Chat"),
        &["<Control><Shift>y"],
    ),
    hotkey(
        "sidebar.toggle-read",
        G::Session,
        S::ChatList,
        NC_("shortcut window", "Mark the Chat as Read or Unread"),
        &["<Control><Shift>r"],
    ),
    // Chat
    hotkey(
        "chat-action-bar.select-file",
        G::Chat,
        S::Chat,
        NC_("shortcut window", "Attach File"),
        &["<Control>o"],
    ),
    hotkey(
        "session.paste",
        G::SessionLocal,
        S::Chat,
        NC_("shortcut window", "Send Photo from Clipboard"),
        &["<Control>v"],
    ),
    hotkey(
        "chat-action-bar.show-emoji",
        G::Chat,
        S::Chat,
        NC_("shortcut window", "Emoji"),
        &["<Control>e"],
    ),
    hotkey(
        "chat-history.focus-prev",
        G::Chat,
        S::Chat,
        NC_("shortcut window", "Go to the Older Message"),
        &["<Control>Up"],
    ),
    hotkey(
        "chat-history.focus-next",
        G::Chat,
        S::Chat,
        NC_("shortcut window", "Go to the Newer Message"),
        &["<Control>Down"],
    ),
    // No keys: R replies to the focused message.
    hotkey(
        "chat-history.reply-prev",
        G::Chat,
        S::Chat,
        NC_("shortcut window", "Reply to an Older Message"),
        &[],
    ),
    hotkey(
        "chat-history.reply-next",
        G::Chat,
        S::Chat,
        NC_("shortcut window", "Reply to a Newer Message"),
        &[],
    ),
    hotkey(
        "chat-history.scroll-down",
        G::Chat,
        S::Chat,
        NC_("shortcut window", "Scroll to the Newest Message"),
        &["<Control>End"],
    ),
    hotkey(
        "chat-history.scroll-to-mention",
        G::Chat,
        S::Chat,
        NC_("shortcut window", "Next Mention"),
        &["<Alt>2"],
    ),
    hotkey(
        "chat-history.search",
        G::Session,
        S::Chat,
        NC_("shortcut window", "Search in the Chat"),
        &["<Control>f"],
    ),
    hotkey(
        "chat-history.view-info",
        G::Chat,
        S::Chat,
        NC_("shortcut window", "Chat Info"),
        &["<Alt>i"],
    ),
    hotkey(
        "chat-history.ghost-contact",
        G::Chat,
        S::Chat,
        NC_("shortcut window", "Ghost Mode for the Contact"),
        &[],
    ),
    hotkey(
        "chat-action-bar.toggle-mute",
        G::Chat,
        S::Chat,
        NC_("shortcut window", "Mute or Unmute the Chat"),
        &["<Alt>m"],
    ),
    hotkey(
        "chat-history.leave-chat",
        G::Chat,
        S::Chat,
        NC_("shortcut window", "Leave the Chat"),
        &[],
    ),
    // Composer
    hotkey(
        "chat-action-bar.edit-last",
        G::Composer,
        S::Composer,
        NC_("shortcut window", "Edit the Previous Message"),
        &["Up"],
    ),
    hotkey(
        "chat-action-bar.edit-next",
        G::Composer,
        S::Composer,
        NC_("shortcut window", "Edit the Next Message"),
        &["Down"],
    ),
    hotkey(
        "chat-history.page-up",
        G::Composer,
        S::Composer,
        NC_("shortcut window", "Scroll the Messages Up"),
        &["Page_Up", "KP_Page_Up"],
    ),
    hotkey(
        "chat-history.page-down",
        G::Composer,
        S::Composer,
        NC_("shortcut window", "Scroll the Messages Down"),
        &["Page_Down", "KP_Page_Down"],
    ),
    hotkey(
        "chat-action-bar.cancel-action",
        G::Composer,
        S::Composer,
        NC_("shortcut window", "Cancel Reply or Edit"),
        &["Escape"],
    ),
    hotkey(
        "chat-history.focus-history",
        G::Composer,
        S::Composer,
        NC_("shortcut window", "Go to the Messages"),
        &["<Shift>Tab"],
    ),
    hotkey(
        "chat-action-bar.bold",
        G::Composer,
        S::Composer,
        NC_("shortcut window", "Bold"),
        &["<Control>b"],
    ),
    hotkey(
        "chat-action-bar.italic",
        G::Composer,
        S::Composer,
        NC_("shortcut window", "Italic"),
        &["<Control>i"],
    ),
    hotkey(
        "chat-action-bar.strikethrough",
        G::Composer,
        S::Composer,
        NC_("shortcut window", "Strikethrough"),
        &["<Control><Shift>x"],
    ),
    hotkey(
        "chat-action-bar.monospace",
        G::Composer,
        S::Composer,
        NC_("shortcut window", "Monospace"),
        &["<Control><Shift>m"],
    ),
    hotkey(
        "chat-action-bar.link",
        G::Composer,
        S::Composer,
        NC_("shortcut window", "Link"),
        &["<Control>k"],
    ),
    // The message that has the focus
    hotkey(
        "message-row.menu",
        G::Message,
        S::Message,
        NC_("shortcut window", "Message Menu"),
        &["Return", "Menu", "<Shift>F10"],
    ),
    hotkey(
        "message-row.reply",
        G::Message,
        S::Message,
        NC_("shortcut window", "Reply"),
        &["r"],
    ),
    hotkey(
        "message-row.edit",
        G::Message,
        S::Message,
        NC_("shortcut window", "Edit"),
        &["e"],
    ),
    hotkey(
        "message-row.forward",
        G::Message,
        S::Message,
        NC_("shortcut window", "Forward"),
        &["f"],
    ),
    hotkey(
        "message-row.copy-text",
        G::Message,
        S::Message,
        NC_("shortcut window", "Copy Text"),
        &["<Control>c"],
    ),
    hotkey(
        "message-row.react-menu",
        G::Message,
        S::Message,
        NC_("shortcut window", "React"),
        &["<Control>r"],
    ),
    hotkey(
        "message-row.select",
        G::Message,
        S::Message,
        NC_("shortcut window", "Select"),
        &["space"],
    ),
    hotkey(
        "message-row.save",
        G::Message,
        S::Message,
        NC_("shortcut window", "Save File"),
        &["<Control>s"],
    ),
    hotkey(
        "message-row.delete",
        G::Message,
        S::Message,
        NC_("shortcut window", "Delete"),
        &["Delete"],
    ),
    hotkey(
        "message-row.show-edit-history",
        G::Message,
        S::Message,
        NC_("shortcut window", "Edit History"),
        &[],
    ),
    hotkey(
        "chat-history.focus-composer",
        G::Message,
        S::Message,
        NC_("shortcut window", "Back to the Composer"),
        &["Escape"],
    ),
    // Selected messages
    hotkey(
        "chat-history.reply-selected",
        G::Selection,
        S::Selection,
        NC_("shortcut window", "Reply"),
        &["r"],
    ),
    hotkey(
        "chat-history.forward-selected",
        G::Selection,
        S::Selection,
        NC_("shortcut window", "Forward"),
        &["f"],
    ),
    hotkey(
        "chat-history.copy-selected",
        G::Selection,
        S::Selection,
        NC_("shortcut window", "Copy"),
        &["<Control>c"],
    ),
    hotkey(
        "chat-history.delete-selected",
        G::Selection,
        S::Selection,
        NC_("shortcut window", "Delete"),
        &["Delete"],
    ),
    // Media viewer
    hotkey(
        "media-viewer.previous",
        G::MediaViewer,
        S::MediaViewer,
        NC_("shortcut window", "Previous"),
        &["Left"],
    ),
    hotkey(
        "media-viewer.next",
        G::MediaViewer,
        S::MediaViewer,
        NC_("shortcut window", "Next"),
        &["Right"],
    ),
    hotkey(
        "media-viewer.zoom-in",
        G::MediaViewer,
        S::MediaViewer,
        NC_("shortcut window", "Zoom In"),
        &["<Control>plus", "<Control>equal", "<Control>KP_Add"],
    ),
    hotkey(
        "media-viewer.zoom-out",
        G::MediaViewer,
        S::MediaViewer,
        NC_("shortcut window", "Zoom Out"),
        &["<Control>minus", "<Control>KP_Subtract"],
    ),
    hotkey(
        "media-viewer.zoom-reset",
        G::MediaViewer,
        S::MediaViewer,
        NC_("shortcut window", "Original Size"),
        &["<Control>0"],
    ),
    hotkey(
        "media-viewer.save",
        G::MediaViewer,
        S::MediaViewer,
        NC_("shortcut window", "Save"),
        &["<Control>s"],
    ),
    hotkey(
        "media-viewer.close",
        G::MediaViewer,
        S::MediaViewer,
        NC_("shortcut window", "Close"),
        &["Escape"],
    ),
    // Map
    hotkey(
        "map-window.zoom-in",
        G::Map,
        S::Map,
        NC_("shortcut window", "Zoom In"),
        &["<Control>plus", "<Control>equal", "<Control>KP_Add"],
    ),
    hotkey(
        "map-window.zoom-out",
        G::Map,
        S::Map,
        NC_("shortcut window", "Zoom Out"),
        &["<Control>minus", "<Control>KP_Subtract"],
    ),
    hotkey(
        "map-window.center-marker",
        G::Map,
        S::Map,
        NC_("shortcut window", "Center the Marker"),
        &["c"],
    ),
    hotkey(
        "map-window.open",
        G::Map,
        S::Map,
        NC_("shortcut window", "Open in a Map App"),
        &["<Control>o"],
    ),
    hotkey(
        "map-window.close",
        G::Map,
        S::Map,
        NC_("shortcut window", "Close"),
        &["Escape"],
    ),
    // Mini Apps
    hotkey(
        "mini-app.detach",
        G::MiniApp,
        S::MiniApp,
        NC_("shortcut window", "Open in a Window"),
        &[],
    ),
    hotkey(
        "mini-app.add-shortcut",
        G::MiniApp,
        S::MiniApp,
        NC_("shortcut window", "Add to the Applications"),
        &[],
    ),
];

/// Keys that are not configurable, shown in the shortcuts dialog.
pub(crate) fn fixed_keys() -> Vec<(Section, String, &'static str)> {
    vec![
        (S::General, pgettext(CONTEXT, "Close Dialog"), "Escape"),
        (S::Composer, pgettext(CONTEXT, "Send Message"), "Return"),
        (S::Composer, pgettext(CONTEXT, "New Line"), "<Shift>Return"),
        (
            S::Message,
            pgettext(CONTEXT, "Move Between Messages"),
            "Up Down",
        ),
        (
            S::Selection,
            pgettext(CONTEXT, "Leave Message Selection"),
            "Escape",
        ),
    ]
}

pub(crate) fn find(id: &str) -> Option<&'static Hotkey> {
    HOTKEYS.iter().find(|hotkey| hotkey.id == id)
}

/// A key and its modifiers.
pub(crate) type Accel = (gdk::Key, gdk::ModifierType);

/// Parses a key written as a GTK accelerator.
///
/// `gtk_accelerator_parse` and `gtk_accelerator_name` only look the names
/// of the keys up, so they are called directly: their bindings want GTK to
/// be initialized, which the file and its tests do not need.
pub(crate) fn parse_accel(text: &str) -> Option<Accel> {
    let text = std::ffi::CString::new(text.trim()).ok()?;
    let mut key = 0;
    let mut modifiers = 0;
    // SAFETY: a NUL-terminated string and two out parameters.
    let parsed =
        unsafe { gtk::ffi::gtk_accelerator_parse(text.as_ptr(), &mut key, &mut modifiers) };
    if parsed == glib::ffi::GFALSE || key == 0 {
        return None;
    }
    // SAFETY: values that GTK returned.
    unsafe { Some((from_glib(key), from_glib(modifiers))) }
}

/// The name of a key, as `gtk_accelerator_parse` reads it.
pub(crate) fn accel_name(accel: Accel) -> String {
    // SAFETY: GTK returns a new string, which is taken over.
    unsafe {
        let name: glib::GString = from_glib_full(gtk::ffi::gtk_accelerator_name(
            accel.0.into_glib(),
            accel.1.into_glib(),
        ));
        name.to_string()
    }
}

/// The keys of every hotkey: the defaults, replaced by the entries of
/// `hotkeys.toml`.
pub(crate) type Bindings = HashMap<&'static str, Vec<Accel>>;

pub(crate) fn default_bindings() -> Bindings {
    HOTKEYS
        .iter()
        .map(|hotkey| {
            let accels = hotkey
                .defaults
                .iter()
                .filter_map(|a| parse_accel(a))
                .collect();
            (hotkey.id, accels)
        })
        .collect()
}

/// Reads `hotkeys.toml`: the bindings, and the warnings about the entries
/// that were skipped. A file that is not TOML is an error.
pub(crate) fn parse_config(text: &str) -> Result<(Bindings, Vec<String>), String> {
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;

    let mut entries = Vec::new();
    flatten(&table, "", &mut entries);

    let mut bindings = default_bindings();
    let mut warnings = Vec::new();
    for (id, value) in entries {
        let Some(hotkey) = find(&id) else {
            warnings.push(format!("unknown hotkey `{id}`"));
            continue;
        };
        let keys = match value {
            toml::Value::String(key) => vec![key.clone()],
            toml::Value::Array(keys) => {
                let mut strings = Vec::new();
                for key in keys {
                    match key.as_str() {
                        Some(key) => strings.push(key.to_owned()),
                        None => warnings.push(format!("`{id}`: `{key}` is not a string")),
                    }
                }
                strings
            }
            other => {
                warnings.push(format!(
                    "`{id}`: a key or a list of keys expected, not `{other}`"
                ));
                continue;
            }
        };
        let mut accels = Vec::new();
        for key in keys {
            match parse_accel(&key) {
                Some(accel) if !accels.contains(&accel) => accels.push(accel),
                Some(_) => {}
                None => warnings.push(format!("`{id}`: `{key}` is not a key")),
            }
        }
        bindings.insert(hotkey.id, accels);
    }

    Ok((bindings, warnings))
}

/// The entries of a table, with the keys of the nested tables joined by
/// dots: `sidebar.next-chat = …` is a table `sidebar` in TOML.
fn flatten<'a>(table: &'a toml::Table, prefix: &str, entries: &mut Vec<(String, &'a toml::Value)>) {
    for (key, value) in table {
        let id = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            toml::Value::Table(table) => flatten(table, &id, entries),
            value => entries.push((id, value)),
        }
    }
}

/// The path of `hotkeys.toml`.
pub(crate) fn config_path() -> PathBuf {
    glib::user_config_dir()
        .join(crate::app_dir_name(crate::config::PROFILE))
        .join("hotkeys.toml")
}

/// Handles a hotkey of a group: the action and its parameter. Returns
/// whether it handled the key; if not, the key goes on to the focused
/// widget or to the next controller.
pub(crate) type Handler = Rc<dyn Fn(&'static str, Option<i32>) -> bool>;

struct Attached {
    controller: glib::WeakRef<gtk::ShortcutController>,
    group: Group,
    handler: Handler,
}

#[derive(Default)]
struct State {
    bindings: Option<Bindings>,
    attached: Vec<Attached>,
    app: Option<glib::WeakRef<gtk::Application>>,
    monitor: Option<gio::FileMonitor>,
    on_error: Option<Rc<dyn Fn(String)>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// The keys of a hotkey, as they are in force.
pub(crate) fn accels(id: &str) -> Vec<Accel> {
    let Some(hotkey) = find(id) else {
        return Vec::new();
    };
    STATE.with_borrow(|state| match &state.bindings {
        Some(bindings) => bindings.get(hotkey.id).cloned().unwrap_or_default(),
        None => hotkey
            .defaults
            .iter()
            .filter_map(|a| parse_accel(a))
            .collect(),
    })
}

/// Reads `hotkeys.toml`, sets the accelerators of the application and reads
/// the file again whenever it changes. `on_error` shows the problems of a
/// file that changed.
pub(crate) fn init(app: &impl IsA<gtk::Application>, on_error: impl Fn(String) + 'static) {
    STATE.with_borrow_mut(|state| {
        state.app = Some(app.upcast_ref::<gtk::Application>().downgrade());
        state.on_error = Some(Rc::new(on_error));
    });

    if let Err(message) = reload() {
        log::warn!("{message}");
    }

    let file = gio::File::for_path(config_path());
    match file.monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
        Ok(monitor) => {
            monitor.connect_changed(|_, _, _, event| {
                use gio::FileMonitorEvent as E;
                if matches!(
                    event,
                    E::ChangesDoneHint
                        | E::Created
                        | E::Deleted
                        | E::MovedIn
                        | E::MovedOut
                        | E::Renamed
                ) {
                    if let Err(message) = reload() {
                        log::warn!("{message}");
                        let on_error = STATE.with_borrow(|state| state.on_error.clone());
                        if let Some(on_error) = on_error {
                            on_error(message);
                        }
                    }
                }
            });
            STATE.with_borrow_mut(|state| state.monitor = Some(monitor));
        }
        Err(e) => log::warn!("Cannot watch {}: {e}", config_path().display()),
    }
}

/// Reads `hotkeys.toml` again and applies it. A file that cannot be read
/// keeps the keys in force; an entry that is wrong keeps its defaults.
pub(crate) fn reload() -> Result<(), String> {
    let path = config_path();
    let (bindings, result) = match std::fs::read_to_string(&path) {
        Ok(text) => match parse_config(&text) {
            Ok((bindings, warnings)) => {
                for warning in &warnings {
                    log::warn!("{}: {warning}", path.display());
                }
                let result = match warnings.first() {
                    Some(first) => Err(format!("{}: {first}", path.display())),
                    None => Ok(()),
                };
                log::info!("Hotkeys read from {}", path.display());
                (bindings, result)
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (default_bindings(), Ok(())),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };

    set_bindings(bindings);
    result
}

/// Puts `bindings` in force.
fn set_bindings(bindings: Bindings) {
    STATE.with_borrow_mut(|state| state.bindings = Some(bindings));
    apply();
}

/// Puts the keys in force into the application and the controllers.
fn apply() {
    let (app, attached) = STATE.with_borrow_mut(|state| {
        state.attached.retain(|a| a.controller.upgrade().is_some());
        let attached: Vec<_> = state
            .attached
            .iter()
            .filter_map(|a| Some((a.controller.upgrade()?, a.group, a.handler.clone())))
            .collect();
        (state.app.as_ref().and_then(|app| app.upgrade()), attached)
    });

    if let Some(app) = app {
        for hotkey in HOTKEYS.iter().filter(|h| h.group == Group::App) {
            let names: Vec<String> = accels(hotkey.id).into_iter().map(accel_name).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            app.set_accels_for_action(hotkey.action, &names);
        }
    }

    for (controller, group, handler) in attached {
        fill(&controller, group, &handler);
    }
}

/// Replaces the shortcuts of `controller` by those of `group`.
fn fill(controller: &gtk::ShortcutController, group: Group, handler: &Handler) {
    while let Some(shortcut) = controller.item(0).and_downcast::<gtk::Shortcut>() {
        controller.remove_shortcut(&shortcut);
    }
    for hotkey in HOTKEYS.iter().filter(|h| h.group == group) {
        for (key, modifiers) in accels(hotkey.id) {
            let handler = handler.clone();
            let (action, arg) = (hotkey.action, hotkey.arg);
            controller.add_shortcut(gtk::Shortcut::new(
                Some(gtk::KeyvalTrigger::new(key, modifiers)),
                Some(gtk::CallbackAction::new(move |_, _| {
                    if handler(action, arg) {
                        glib::Propagation::Stop
                    } else {
                        glib::Propagation::Proceed
                    }
                })),
            ));
        }
    }
}

/// Adds to `widget` a shortcut controller with the hotkeys of `group`.
///
/// `capture` handles the keys before the focused widget (as Ctrl+Tab, which
/// a text view takes otherwise); `scope` says whether the keys work only
/// with the focus inside `widget` (`Local`) or anywhere in the window.
pub(crate) fn attach(
    widget: &impl IsA<gtk::Widget>,
    group: Group,
    capture: bool,
    scope: gtk::ShortcutScope,
    handler: impl Fn(&'static str, Option<i32>) -> bool + 'static,
) -> gtk::ShortcutController {
    let controller = gtk::ShortcutController::new();
    controller.set_name(Some(&format!("hotkeys-{group:?}")));
    controller.set_scope(scope);
    if capture {
        controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    }
    let handler: Handler = Rc::new(handler);
    fill(&controller, group, &handler);
    widget.add_controller(controller.clone());

    STATE.with_borrow_mut(|state| {
        state.attached.push(Attached {
            controller: controller.downgrade(),
            group,
            handler,
        })
    });

    controller
}

/// Activates `action` of `widget`, if it is there and enabled.
pub(crate) fn activate(widget: &impl IsA<gtk::Widget>, action: &str, arg: Option<i32>) -> bool {
    let arg = arg.map(|n| n.to_variant());
    widget.activate_action(action, arg.as_ref()).is_ok()
}

/// The rows of the shortcuts dialog: the section, the title and the keys
/// in force, as `AdwShortcutsItem` reads them.
pub(crate) fn dialog_items() -> Vec<(Section, String, String)> {
    let fixed = fixed_keys();
    let mut items = Vec::new();
    for section in Section::ALL {
        let mut chats_shown = false;
        for hotkey in HOTKEYS.iter().filter(|h| h.section == section) {
            if hotkey.action == "sidebar.select-chat" {
                if !chats_shown {
                    chats_shown = true;
                    if let Some(accelerator) = select_chat_accelerator() {
                        items.push((section, hotkey.title(), accelerator));
                    }
                }
                continue;
            }
            let names: Vec<String> = accels(hotkey.id).into_iter().map(accel_name).collect();
            if !names.is_empty() {
                items.push((section, hotkey.title(), names.join(" ")));
            }
        }
        for (_, title, accelerator) in fixed.iter().filter(|(s, _, _)| *s == section) {
            items.push((section, title.clone(), accelerator.to_string()));
        }
    }
    items
}

/// The shortcuts dialog, with the keys in force.
pub(crate) fn shortcuts_dialog() -> adw::ShortcutsDialog {
    let dialog = adw::ShortcutsDialog::new();
    let items = dialog_items();
    for section in Section::ALL {
        let rows: Vec<_> = items.iter().filter(|(s, _, _)| *s == section).collect();
        if rows.is_empty() {
            continue;
        }
        let shortcuts_section = adw::ShortcutsSection::new(Some(&section.title()));
        for (_, title, accelerator) in rows {
            shortcuts_section.add(adw::ShortcutsItem::new(title, accelerator));
        }
        dialog.add(shortcuts_section);
    }
    dialog
}

/// The keys of the hotkeys that open the chats 1 to 9 in one label: a range
/// if they are one key each with the same modifiers, else all of them.
fn select_chat_accelerator() -> Option<String> {
    let keys: Vec<Vec<Accel>> = HOTKEYS
        .iter()
        .filter(|h| h.action == "sidebar.select-chat")
        .map(|h| accels(h.id))
        .collect();
    let singles: Vec<Accel> = keys.iter().filter(|k| k.len() == 1).map(|k| k[0]).collect();
    if singles.len() == keys.len()
        && singles.windows(2).all(|w| w[0].1 == w[1].1)
        && singles.len() > 1
    {
        let (first, last) = (singles[0], singles[singles.len() - 1]);
        return Some(format!("{}...{}", accel_name(first), accel_name(last)));
    }
    let names: Vec<String> = keys.into_iter().flatten().map(accel_name).collect();
    (!names.is_empty()).then(|| names.join(" "))
}

/// The controllers follow the bindings, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_check() {
    eprintln!("hotkeys: the controllers and the dialog follow the bindings");

    crate::model::test_support::isolated(|| {
        let names = |controller: &gtk::ShortcutController| -> Vec<String> {
            (0..controller.n_items())
                .filter_map(|i| controller.item(i).and_downcast::<gtk::Shortcut>())
                .filter_map(|s| s.trigger().map(|t| t.to_str().to_string()))
                .collect()
        };

        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let hits = Rc::new(RefCell::new(Vec::new()));
        let controller = attach(
            &widget,
            Group::MediaViewer,
            false,
            gtk::ShortcutScope::Local,
            {
                let hits = hits.clone();
                move |action, arg| {
                    hits.borrow_mut().push((action, arg));
                    action != "media-viewer.close"
                }
            },
        );
        assert!(
            names(&controller).contains(&"<Control>s".to_owned()),
            "{:?}",
            names(&controller)
        );

        // A changed file replaces the keys of the attached controllers.
        let (bindings, warnings) = parse_config(
            r#"
            "media-viewer.save" = "<Alt>s"
            "media-viewer.close" = ["q", "Escape"]
            "sidebar.select-chat-9" = []
            "#,
        )
        .unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        set_bindings(bindings);
        let shown = names(&controller);
        assert!(shown.contains(&"<Alt>s".to_owned()), "{shown:?}");
        assert!(!shown.contains(&"<Control>s".to_owned()), "{shown:?}");

        // A key runs the handler with the action; a handler that refuses the
        // key lets it go on.
        let shortcut = |name: &str| {
            (0..controller.n_items())
                .filter_map(|i| controller.item(i).and_downcast::<gtk::Shortcut>())
                .find(|s| s.trigger().is_some_and(|t| t.to_str() == name))
                .unwrap()
        };
        let run = |name: &str| {
            shortcut(name).action().unwrap().activate(
                gtk::ShortcutActionFlags::empty(),
                &widget,
                None,
            )
        };
        assert!(run("<Alt>s"));
        assert!(!run("q"));
        assert_eq!(
            *hits.borrow(),
            [("media-viewer.save", None), ("media-viewer.close", None)]
        );

        // The dialog shows the keys in force: the chats 1 to 8 are no range
        // any more.
        let items = dialog_items();
        let row = |title: &str| {
            items
                .iter()
                .find(|(_, t, _)| t == title)
                .map(|(_, _, keys)| keys.clone())
        };
        assert_eq!(row("Save").as_deref(), Some("<Alt>s"));
        assert_eq!(row("Close Window").as_deref(), Some("<Control>w"));
        let chats = row(SELECT_CHAT_TITLE).unwrap();
        assert!(!chats.contains("..."), "{chats}");
        assert!(
            chats.contains("<Control>8") && !chats.contains("<Control>9"),
            "{chats}"
        );
        // A hotkey without keys has no row.
        assert_eq!(row("Leave the Chat"), None);

        set_bindings(default_bindings());
        assert_eq!(
            row_of_defaults(SELECT_CHAT_TITLE).as_deref(),
            Some("<Control>1...<Control>9")
        );

        // The controller of a widget that is gone is dropped.
        drop(controller);
        drop(widget);
        set_bindings(default_bindings());
        STATE.with_borrow(|state| {
            assert!(state
                .attached
                .iter()
                .all(|a| a.controller.upgrade().is_some()))
        });
    });

    fn row_of_defaults(title: &str) -> Option<String> {
        dialog_items()
            .into_iter()
            .find(|(_, t, _)| t == title)
            .map(|(_, _, keys)| keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique() {
        for (i, hotkey) in HOTKEYS.iter().enumerate() {
            assert!(
                HOTKEYS[i + 1..].iter().all(|h| h.id != hotkey.id),
                "`{}` twice",
                hotkey.id
            );
        }
    }

    #[test]
    fn defaults_are_keys() {
        for hotkey in HOTKEYS {
            for key in hotkey.defaults {
                assert!(parse_accel(key).is_some(), "`{}`: `{key}`", hotkey.id);
            }
        }
    }

    /// Two hotkeys of a group with the same key: only one could work.
    #[test]
    fn defaults_do_not_clash_within_a_group() {
        let bindings = default_bindings();
        for (i, a) in HOTKEYS.iter().enumerate() {
            for b in HOTKEYS[i + 1..].iter().filter(|b| b.group == a.group) {
                for accel in &bindings[a.id] {
                    assert!(
                        !bindings[b.id].contains(accel),
                        "`{}` and `{}` both have {}",
                        a.id,
                        b.id,
                        accel_name(*accel)
                    );
                }
            }
        }
    }

    #[test]
    fn the_file_replaces_the_defaults_of_its_entries() {
        let (bindings, warnings) = parse_config(
            r#"
            "chat-action-bar.select-file" = ["<Control>o", "<Control><Shift>a"]
            "session.show-contacts" = []
            sidebar.next-chat = "<Alt>j"
            "#,
        )
        .unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");

        let key = |text| parse_accel(text).unwrap();
        assert_eq!(
            bindings["chat-action-bar.select-file"],
            vec![key("<Control>o"), key("<Control><Shift>a")]
        );
        assert!(bindings["session.show-contacts"].is_empty());
        assert_eq!(bindings["sidebar.next-chat"], vec![key("<Alt>j")]);
        // The others keep their defaults
        assert_eq!(bindings["app.quit"], vec![key("<Control>q")]);
    }

    #[test]
    fn wrong_entries_are_warned_about_and_keep_their_defaults() {
        let (bindings, warnings) = parse_config(
            r#"
            "no.such-action" = ["<Control>x"]
            "app.quit" = ["<Control>q", "<Bogus>", 7]
            "window.close" = 7
            "#,
        )
        .unwrap();
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert_eq!(
            bindings["app.quit"],
            vec![parse_accel("<Control>q").unwrap()]
        );
        assert_eq!(
            bindings["window.close"],
            vec![parse_accel("<Control>w").unwrap()]
        );
    }

    #[test]
    fn a_file_that_is_not_toml_is_an_error() {
        assert!(parse_config("app.quit = [").is_err());
    }
}
