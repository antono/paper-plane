//! Development-only UI automation bridge, used by the end-to-end tests.
//!
//! Registers `GAction`s on the [`Application`] on the `Devel` profile only.
//! `GApplication` exports its actions on the session bus (`org.gtk.Actions`),
//! so a driver activates them with `gdbus` at the object path of the
//! application id, `/app/drey/PaperPlane/Devel`:
//!
//! ```sh
//! gdbus call --session --dest app.drey.PaperPlane.Devel \
//!   --object-path /app/drey/PaperPlane/Devel \
//!   --method org.gtk.Actions.Activate auto-open-chat "[<int64 1001>]" '{}'
//! ```
//!
//! Actions that report something write a file under [`output_dir`]
//! (`$XDG_CACHE_HOME/paper-plane/automation`, or `PAPER_PLANE_AUTOMATION_DIR`).
//!
//! Adapted from the automation bridge of Yacha's modernization branch
//! (Yach0/paper-plane@58bc497a). Unlike there, sending text goes through the
//! composer of the open chat, so the UI path is what gets tested.

use adw::prelude::*;
use glib::clone;
use gtk::gio;
use gtk::glib;

use crate::application::Application;
use crate::config;
use crate::model;
use crate::types::ChatId;
use crate::types::ClientId;
use crate::ui;
use crate::utils;

/// Directory where automation artifacts are written.
pub(crate) fn output_dir() -> std::path::PathBuf {
    let dir = std::env::var_os("PAPER_PLANE_AUTOMATION_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            glib::user_cache_dir()
                .join("paper-plane")
                .join("automation")
        });
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::warn!("Could not create {}: {e:?}", dir.display());
    }
    dir
}

/// Whether `name` names a file in the output directory: the names come from
/// the callers of the actions (screenshots), so they must not reach out of it.
fn is_artifact_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn write_artifact(name: &str, contents: &[u8]) {
    if !is_artifact_name(name) {
        log::warn!("automation: refusing to write the artifact {name:?}");
        return;
    }
    let path = output_dir().join(name);
    // Written to a temporary file first, so a driver polling for the file
    // never reads it half-written.
    let tmp = path.with_extension("part");
    match std::fs::write(&tmp, contents).and_then(|_| std::fs::rename(&tmp, &path)) {
        Ok(()) => log::info!("automation: wrote {}", path.display()),
        Err(e) => log::warn!("automation: failed to write {}: {e:?}", path.display()),
    }
}

/// Calls `f` for `widget` and all its descendants.
fn walk(widget: &gtk::Widget, f: &mut dyn FnMut(&gtk::Widget)) {
    f(widget);
    let mut child = widget.first_child();
    while let Some(c) = child {
        walk(&c, f);
        child = c.next_sibling();
    }
}

/// The first descendant of `widget` of type `T`, depth first.
fn descendant<T: IsA<gtk::Widget>>(widget: &gtk::Widget) -> Option<T> {
    if let Some(found) = widget.downcast_ref::<T>() {
        return Some(found.clone());
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        if let Some(found) = descendant::<T>(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

/// Every descendant of `widget` of type `T`.
fn descendants<T: IsA<gtk::Widget>>(widget: &gtk::Widget) -> Vec<T> {
    let mut found = Vec::new();
    if let Some(widget) = widget.downcast_ref::<T>() {
        found.push(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        found.extend(descendants::<T>(&c));
        child = c.next_sibling();
    }
    found
}

/// Renders a shown native widget (a popover) to `<output_dir>/<name>.png`.
fn render_widget(widget: &gtk::Widget, name: &str) {
    let Some(renderer) = widget.native().and_then(|native| native.renderer()) else {
        log::warn!("render: {name} is not realized");
        return;
    };
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, widget.width() as f64, widget.height() as f64);
    let Some(node) = snapshot.to_node() else {
        log::warn!("render: {name} draws nothing");
        return;
    };
    let texture = renderer.render_texture(&node, None);
    write_artifact(&format!("{name}.png"), &texture.save_to_png_bytes());
}

impl Application {
    /// Registers the automation actions. No-op on non-`Devel` builds.
    pub(crate) fn setup_automation(&self) {
        if config::PROFILE != "Devel" {
            return;
        }

        log::info!(
            "Automation bridge enabled; artifacts are written to {}",
            output_dir().display()
        );

        self.add_auto_action(
            "auto-screenshot",
            Some(glib::VariantTy::STRING),
            |app, p| {
                let name = p
                    .and_then(|p| p.get::<String>())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| "screenshot".to_owned());
                app.auto_screenshot(&name);
            },
        );
        self.add_auto_action("auto-state", None, |app, _| app.auto_state());
        self.add_auto_action("auto-list-chats", None, |app, _| app.auto_list_chats());
        self.add_auto_action("auto-list-folders", None, |app, _| app.auto_list_folders());
        self.add_auto_action(
            "auto-open-chat",
            Some(glib::VariantTy::INT64),
            |app, p| match p.and_then(|p| p.get::<i64>()) {
                Some(chat_id) => app.auto_open_chat(chat_id),
                None => log::warn!("auto-open-chat: missing chat id"),
            },
        );
        self.add_auto_action(
            "auto-open-topic",
            Some(glib::VariantTy::INT32),
            |app, p| match p.and_then(|p| p.get::<i32>()) {
                Some(topic_id) => app.auto_open_topic(topic_id),
                None => log::warn!("auto-open-topic: missing topic id"),
            },
        );
        self.add_auto_action("auto-focus-chat-list", None, |app, _| {
            if let Some(list) = app
                .auto_window()
                .and_then(|w| descendant::<ui::SidebarChatList>(w.upcast_ref()))
            {
                list.focus_chat();
            }
        });
        self.add_auto_action("auto-back", None, |app, _| app.auto_back());
        self.add_auto_action(
            "auto-hotkey",
            Some(glib::VariantTy::STRING),
            |app, p| match p.and_then(|p| p.get::<String>()) {
                Some(keys) => app.auto_hotkey(&keys),
                None => log::warn!("auto-hotkey: missing keys"),
            },
        );
        self.add_auto_action(
            "auto-composer-text",
            Some(glib::VariantTy::STRING),
            |app, p| match p.and_then(|p| p.get::<String>()) {
                Some(text) => app.auto_composer_text(text),
                None => log::warn!("auto-composer-text: missing text"),
            },
        );
        // Sends what is in the composer, as its button does.
        self.add_auto_action("auto-composer-send", None, |app, _| {
            let bar = app
                .auto_window()
                .and_then(|window| descendant::<ui::ChatActionBar>(window.upcast_ref()));
            match bar.map(|bar| bar.activate_action("chat-action-bar.send-message", None)) {
                Some(Ok(())) => (),
                _ => log::warn!("auto-composer-send: no composer"),
            }
        });
        self.add_auto_action("auto-composer-menu", None, |app, _| {
            app.auto_composer_menu()
        });
        self.add_auto_action(
            "auto-send-text",
            Some(glib::VariantTy::STRING),
            |app, p| match p.and_then(|p| p.get::<String>()) {
                Some(text) => app.auto_send_text(text),
                None => log::warn!("auto-send-text: missing text"),
            },
        );
        self.add_auto_action(
            "auto-submit-phone",
            Some(glib::VariantTy::STRING),
            |app, p| {
                if let Some(phone) = p.and_then(|p| p.get::<String>()) {
                    app.auto_submit_phone(phone);
                }
            },
        );
        self.add_auto_action(
            "auto-set-boolean",
            Some(glib::VariantTy::new("(sb)").unwrap()),
            |_, p| match p.and_then(|p| p.get::<(String, bool)>()) {
                Some((key, value)) => {
                    let settings = gio::Settings::new(config::APP_ID);
                    if let Err(e) = settings.set_boolean(&key, value) {
                        log::warn!("auto-set-boolean: {e}");
                    }
                }
                None => log::warn!("auto-set-boolean: missing parameters"),
            },
        );
        self.add_auto_action(
            "auto-set-string",
            Some(glib::VariantTy::new("(ss)").unwrap()),
            |_, p| match p.and_then(|p| p.get::<(String, String)>()) {
                Some((key, value)) => {
                    let settings = gio::Settings::new(config::APP_ID);
                    if let Err(e) = settings.set_string(&key, &value) {
                        log::warn!("auto-set-string: {e}");
                    }
                }
                None => log::warn!("auto-set-string: missing parameters"),
            },
        );
        self.add_auto_action("auto-close-window", None, |app, _| {
            // As the window's close button does
            if let Some(window) = app.auto_window() {
                window.close();
            }
        });
        self.add_auto_action(
            "auto-message-menu",
            Some(glib::VariantTy::INT64),
            |app, p| match p.and_then(|p| p.get::<i64>()) {
                Some(id) => app.auto_message_menu(id, false),
                None => log::warn!("auto-message-menu: missing message id"),
            },
        );
        self.add_auto_action(
            "auto-link-menu",
            Some(glib::VariantTy::INT64),
            |app, p| match p.and_then(|p| p.get::<i64>()) {
                Some(id) => app.auto_message_menu(id, true),
                None => log::warn!("auto-link-menu: missing message id"),
            },
        );
        self.add_auto_action(
            "auto-avatar-click",
            Some(glib::VariantTy::INT64),
            |app, p| match p.and_then(|p| p.get::<i64>()) {
                Some(id) => app.auto_avatar_click(id),
                None => log::warn!("auto-avatar-click: missing message id"),
            },
        );
        self.add_auto_action(
            "auto-edit-history",
            Some(glib::VariantTy::INT64),
            |app, p| match p.and_then(|p| p.get::<i64>()) {
                Some(id) => app.auto_edit_history(id),
                None => log::warn!("auto-edit-history: missing message id"),
            },
        );
        self.add_auto_action(
            "auto-react",
            Some(glib::VariantTy::new("(xs)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(i64, String)>()) {
                Some((message_id, emoji)) => match app.open_chat_message(message_id) {
                    Some(message) => message.toggle_reaction(model::reaction_type_from_key(&emoji)),
                    None => log::warn!("auto-react: message {message_id} is not loaded"),
                },
                None => log::warn!("auto-react: missing parameters"),
            },
        );
        self.add_auto_action(
            "auto-fetch-properties",
            Some(glib::VariantTy::INT64),
            |app, p| {
                match p
                    .and_then(|p| p.get::<i64>())
                    .and_then(|id| app.open_chat_message(id))
                {
                    // What opening the context menu of the message does
                    Some(message) => message.fetch_properties(),
                    None => log::warn!("auto-fetch-properties: message not loaded"),
                }
            },
        );
        self.add_auto_action(
            "auto-pin",
            Some(glib::VariantTy::new("(xbb)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(i64, bool, bool)>()) {
                // What the pin dialog does once confirmed
                Some((id, disable_notification, only_for_self)) => {
                    match app.open_chat_message(id) {
                        Some(message) => utils::spawn(async move {
                            if let Err(e) = message.pin(disable_notification, only_for_self).await {
                                log::warn!("auto-pin: {e:?}");
                            }
                        }),
                        None => log::warn!("auto-pin: message {id} is not loaded"),
                    }
                }
                None => log::warn!("auto-pin: missing parameters"),
            },
        );
        self.add_auto_action(
            "auto-chat-search",
            Some(glib::VariantTy::STRING),
            |app, p| match (app.chat_history(), p.and_then(|p| p.get::<String>())) {
                (Some(history), Some(query)) => history.auto_search(&query),
                _ => log::warn!("auto-chat-search: no chat history or query"),
            },
        );
        self.add_auto_action(
            "auto-chat-search-key",
            Some(glib::VariantTy::STRING),
            |app, p| {
                let key = p
                    .and_then(|p| p.get::<String>())
                    .and_then(gtk::gdk::Key::from_name);
                match (app.chat_history(), key) {
                    (Some(history), Some(key)) => {
                        if !history.auto_search_key(key) {
                            log::warn!("auto-chat-search-key: {key:?} is not handled");
                        }
                    }
                    _ => log::warn!("auto-chat-search-key: no chat history or key"),
                }
            },
        );
        self.add_auto_action("auto-pinned-bar-click", None, |app, _| {
            match app.chat_history() {
                Some(history) => history.pinned_bar().click(),
                None => log::warn!("auto-pinned-bar-click: no chat history"),
            }
        });
        self.add_auto_action(
            "auto-scroll",
            Some(glib::VariantTy::DOUBLE),
            |app, p| match p.and_then(|p| p.get::<f64>()) {
                Some(fraction) => app.auto_scroll(fraction),
                None => log::warn!("auto-scroll: missing fraction"),
            },
        );
        self.add_auto_action(
            "auto-history-action",
            Some(glib::VariantTy::new("(sx)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(String, i64)>()) {
                Some((name, message_id)) => app.auto_history_action(&name, message_id),
                None => log::warn!("auto-history-action: missing parameters"),
            },
        );
        self.add_auto_action(
            "auto-window-size",
            Some(glib::VariantTy::new("(ii)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(i32, i32)>()) {
                Some((width, height)) => app.auto_window_size(width, height),
                None => log::warn!("auto-window-size: missing parameters"),
            },
        );
        self.add_auto_action(
            "auto-info-activate",
            Some(glib::VariantTy::new("(si)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(String, i32)>()) {
                Some((page, index)) => app.auto_info_activate(&page, index),
                None => log::warn!("auto-info-activate: missing parameters"),
            },
        );
        self.add_auto_action(
            "auto-member-action",
            Some(glib::VariantTy::new("(xs)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(i64, String)>()) {
                Some((id, action)) => match app.info_dialog() {
                    Some(dialog) if dialog.automation_member_action(id, &action) => {}
                    _ => log::warn!("auto-member-action: no {action} for member {id}"),
                },
                None => log::warn!("auto-member-action: missing parameters"),
            },
        );
        self.add_auto_action(
            "auto-manage",
            Some(glib::VariantTy::new("(ss)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(String, String)>()) {
                Some((what, arg)) => match app.info_dialog() {
                    Some(dialog) if dialog.automation_manage(&what, &arg) => {}
                    _ => log::warn!("auto-manage: cannot {what}"),
                },
                None => log::warn!("auto-manage: missing parameters"),
            },
        );
        self.add_auto_action(
            "auto-preferences",
            Some(glib::VariantTy::STRING),
            |app, p| match p.and_then(|p| p.get::<String>()) {
                Some(page) => app.auto_preferences(&page),
                None => log::warn!("auto-preferences: missing page"),
            },
        );
        self.add_auto_action("auto-copy-selected", None, |app, _| {
            app.auto_copy_selected()
        });
        self.add_auto_action(
            "auto-delete-selected",
            Some(glib::VariantTy::BOOLEAN),
            |app, p| match p.and_then(|p| p.get::<bool>()) {
                Some(revoke) => app.auto_delete_selected(revoke),
                None => log::warn!("auto-delete-selected: missing revoke flag"),
            },
        );
        self.add_auto_action(
            "auto-forward-selected",
            Some(glib::VariantTy::INT64),
            |app, p| match p.and_then(|p| p.get::<i64>()) {
                Some(chat_id) => app.auto_forward_selected(chat_id),
                None => log::warn!("auto-forward-selected: missing chat id"),
            },
        );
        self.add_auto_action(
            "auto-keep-history",
            Some(glib::VariantTy::BOOLEAN),
            |app, p| match p.and_then(|p| p.get::<bool>()) {
                Some(keep) => app.auto_keep_history(keep),
                None => log::warn!("auto-keep-history: missing flag"),
            },
        );
        self.add_auto_action("auto-delete-options", None, |app, _| {
            app.auto_delete_options()
        });
        self.add_auto_action("auto-download-media", None, |app, _| {
            app.auto_download_media()
        });
        self.add_auto_action(
            "auto-click-photo",
            Some(glib::VariantTy::INT64),
            |app, p| match p.and_then(|p| p.get::<i64>()) {
                Some(id) => app.auto_click_photo(id),
                None => log::warn!("auto-click-photo: no message id"),
            },
        );
        self.add_auto_action("auto-click-animations", None, |app, _| {
            app.auto_click_animations()
        });
        self.add_auto_action(
            "auto-poll-click",
            Some(glib::VariantTy::new("(xi)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(i64, i32)>()) {
                Some((id, position)) => match app.message_poll(id) {
                    Some(poll) => poll.click_option(position.max(0) as usize),
                    None => log::warn!("auto-poll-click: message {id} is not a shown poll"),
                },
                None => log::warn!("auto-poll-click: missing parameters"),
            },
        );
        self.add_auto_action("auto-transcribe", Some(glib::VariantTy::INT64), |app, p| {
            let row = p
                .and_then(|p| p.get::<i64>())
                .and_then(|id| app.message_row(id));
            match row.and_then(|row| descendant::<ui::MessageVoiceNote>(row.upcast_ref())) {
                Some(voice_note) => voice_note.click_transcribe(),
                None => log::warn!("auto-transcribe: not a shown voice note"),
            }
        });
        // Whether a fixed text is recognized, without a model.
        self.add_auto_action(
            "auto-fake-speech",
            Some(glib::VariantTy::BOOLEAN),
            |_, p| {
                crate::speech::set_fake(p.and_then(|p| p.get()).unwrap_or_default());
            },
        );
        // Clicks the dictation button of the composer.
        self.add_auto_action("auto-dictate", None, |app, _| {
            let bar = app
                .auto_window()
                .and_then(|window| descendant::<ui::ChatActionBar>(window.upcast_ref()));
            match bar.map(|bar| bar.activate_action("chat-action-bar.dictate", None)) {
                Some(Ok(())) => (),
                _ => log::warn!("auto-dictate: no composer"),
            }
        });
        self.add_auto_action(
            "auto-poll-vote",
            Some(glib::VariantTy::INT64),
            |app, p| match p.and_then(|p| p.get::<i64>()) {
                Some(id) => match app.message_poll(id) {
                    Some(poll) => poll.click_vote(),
                    None => log::warn!("auto-poll-vote: message {id} is not a shown poll"),
                },
                None => log::warn!("auto-poll-vote: missing message id"),
            },
        );
        self.add_auto_action(
            "auto-dialog-response",
            Some(glib::VariantTy::STRING),
            |app, p| match p.and_then(|p| p.get::<String>()) {
                Some(response) => app.auto_dialog_response(&response),
                None => log::warn!("auto-dialog-response: missing response"),
            },
        );
        self.add_auto_action(
            "auto-select-text",
            Some(glib::VariantTy::new("(xii)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(i64, i32, i32)>()) {
                Some((id, start, end)) => match app.message_row(id) {
                    Some(row) => row.select_text(start, end),
                    None => log::warn!("auto-select-text: message {id} is not shown"),
                },
                None => log::warn!("auto-select-text: missing parameters"),
            },
        );
        self.add_auto_action(
            "auto-row-action",
            Some(glib::VariantTy::new("(sx)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(String, i64)>()) {
                Some((name, id)) => match app.message_row(id) {
                    Some(row) => {
                        if let Err(e) = row.activate_action(&format!("message-row.{name}"), None) {
                            log::warn!("auto-row-action: {e}");
                        }
                    }
                    None => log::warn!("auto-row-action: message {id} is not shown"),
                },
                None => log::warn!("auto-row-action: missing parameters"),
            },
        );
        self.add_auto_action(
            "auto-new-chat",
            Some(glib::VariantTy::STRING),
            |app, p| match p.and_then(|p| p.get::<String>()).as_deref() {
                Some(kind @ ("group" | "channel")) => app.auto_new_chat(kind),
                _ => log::warn!("auto-new-chat: the kind is group or channel"),
            },
        );
        self.add_auto_action(
            "auto-new-chat-create",
            Some(glib::VariantTy::new("(ssax)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(String, String, Vec<i64>)>()) {
                Some((title, description, members)) => {
                    app.auto_new_chat_create(&title, &description, &members)
                }
                None => log::warn!("auto-new-chat-create: missing parameters"),
            },
        );
        self.add_auto_action("auto-search", Some(glib::VariantTy::STRING), |app, p| {
            if let Some(query) = p.and_then(|p| p.get::<String>()) {
                app.auto_search(&query);
            }
        });
        self.add_auto_action("auto-show-contacts", None, |app, _| {
            app.auto_show_contacts()
        });
        self.add_auto_action(
            "auto-contacts-activate",
            Some(glib::VariantTy::STRING),
            |app, p| {
                if let Some(name) = p.and_then(|p| p.get::<String>()) {
                    app.auto_contacts_activate(&name);
                }
            },
        );
        self.add_auto_action("auto-begin-search", None, |app, _| app.auto_begin_search());
        self.add_auto_action(
            "auto-search-activate",
            Some(glib::VariantTy::STRING),
            |app, p| {
                if let Some(name) = p.and_then(|p| p.get::<String>()) {
                    app.auto_search_activate(&name);
                }
            },
        );
        self.add_auto_action(
            "auto-send-file",
            Some(glib::VariantTy::new("(sb)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(String, bool)>()) {
                Some((path, as_file)) => app.auto_send_file(path, as_file),
                None => log::warn!("auto-send-file: missing parameters"),
            },
        );
        self.add_auto_action(
            "auto-submit-registration",
            Some(glib::VariantTy::new("(ss)").unwrap()),
            |app, p| match p.and_then(|p| p.get::<(String, String)>()) {
                Some((first, last)) => app.auto_submit_registration(first, last),
                None => log::warn!("auto-submit-registration: missing parameters"),
            },
        );
        self.add_auto_action(
            "auto-submit-code",
            Some(glib::VariantTy::STRING),
            |app, p| {
                if let Some(code) = p.and_then(|p| p.get::<String>()) {
                    app.auto_submit_code(code);
                }
            },
        );
    }

    fn add_auto_action(
        &self,
        name: &str,
        parameter_type: Option<&glib::VariantTy>,
        handler: impl Fn(&Application, Option<&glib::Variant>) + 'static,
    ) {
        let action = gio::SimpleAction::new(name, parameter_type);
        action.connect_activate(clone!(
            #[weak(rename_to = app)]
            self,
            move |_, param| handler(&app, param)
        ));
        self.add_action(&action);
    }

    /// Presses `keys` (a GTK accelerator) as far as the hotkeys go: the
    /// accelerators of the application, then the controllers of `hotkeys` on
    /// the way from the window to the focused widget, those that capture the
    /// keys first, as GTK runs them. Without a display server to type into,
    /// this runs the keys of `hotkeys.toml` through the same controllers and
    /// handlers as the keyboard.
    fn auto_hotkey(&self, keys: &str) {
        let Some((key, modifiers)) = crate::hotkeys::parse_accel(keys) else {
            log::warn!("auto-hotkey: `{keys}` is not a key");
            return;
        };
        let Some(window) = self.auto_window() else {
            log::warn!("auto-hotkey: no window");
            return;
        };

        let name = gtk::accelerator_name(key, modifiers);
        for action in self.actions_for_accel(&name) {
            let handled = match action.strip_prefix("app.") {
                Some(action) => {
                    self.activate_action(action, None);
                    true
                }
                None => WidgetExt::activate_action(&window, &action, None).is_ok(),
            };
            if handled {
                log::info!("auto-hotkey {keys}: {action}");
                return;
            }
        }

        // The focused widget and its ancestors, up to the window.
        let mut chain = Vec::new();
        let mut widget = gtk::prelude::RootExt::focus(&window);
        while let Some(w) = widget {
            widget = w.parent();
            chain.push(w);
        }
        let capture = chain
            .iter()
            .rev()
            .map(|w| (w, gtk::PropagationPhase::Capture));
        let bubble = chain.iter().map(|w| (w, gtk::PropagationPhase::Bubble));
        for (widget, phase) in capture.chain(bubble) {
            let controllers = widget.observe_controllers();
            for i in 0..controllers.n_items() {
                let Some(controller) = controllers
                    .item(i)
                    .and_downcast::<gtk::ShortcutController>()
                else {
                    continue;
                };
                let is_hotkeys = controller.name().is_some_and(|n| n.starts_with("hotkeys-"));
                if !is_hotkeys || controller.propagation_phase() != phase {
                    continue;
                }
                for j in 0..controller.n_items() {
                    let Some(shortcut) = controller.item(j).and_downcast::<gtk::Shortcut>() else {
                        continue;
                    };
                    let matches = shortcut
                        .trigger()
                        .and_downcast::<gtk::KeyvalTrigger>()
                        .is_some_and(|t| t.keyval() == key && t.modifiers() == modifiers);
                    let handled = matches
                        && shortcut.action().is_some_and(|action| {
                            action.activate(gtk::ShortcutActionFlags::empty(), widget, None)
                        });
                    if handled {
                        log::info!(
                            "auto-hotkey {keys}: {} of {}",
                            controller.name().unwrap_or_default(),
                            widget.type_().name()
                        );
                        return;
                    }
                }
            }
        }
        // A warning, so that a failed test shows it in its log.
        log::warn!(
            "auto-hotkey {keys}: not handled{}",
            if chain.is_empty() {
                ", nothing has the focus"
            } else {
                ""
            }
        );
    }

    /// The main window, also while it is hidden (running in the background).
    /// Resizes the window, e.g. to the size of a phone to check the
    /// adaptive layouts.
    fn auto_window_size(&self, width: i32, height: i32) {
        let Some(window) = self.auto_window() else {
            log::warn!("auto-window-size: no window");
            return;
        };
        window.set_default_size(width, height);
    }

    /// Activates the `index`th item of a tab (`media`, `files`, `links`,
    /// `voice`, `music`) of the open chat info dialog, as a click does.
    fn auto_info_activate(&self, page: &str, index: i32) {
        let Some(dialog) = self.info_dialog() else {
            log::warn!("auto-info-activate: no chat info dialog");
            return;
        };
        if !dialog.activate_shared_item(page, index) {
            log::warn!("auto-info-activate: no item {index} in {page}");
        }
    }

    /// The chat info dialog on top, e.g. that of a member over that of
    /// their group.
    fn info_dialog(&self) -> Option<ui::ChatInfoWindow> {
        self.auto_window()
            .and_then(|w| descendants::<ui::ChatInfoWindow>(w.upcast_ref()).pop())
    }

    /// Shows a page of the preferences, which are opened first when needed.
    fn auto_preferences(&self, page: &str) {
        if self.preferences_dialog().is_none() {
            if let Some(session) = self
                .auto_window()
                .and_then(|w| descendant::<ui::Session>(w.upcast_ref()))
            {
                let _ = session.activate_action("session.show-preferences", None);
            }
        }
        match self.preferences_dialog() {
            Some(dialog) => dialog.automation_show(page),
            None => log::warn!("auto-preferences: no session"),
        }
    }

    fn preferences_dialog(&self) -> Option<ui::PreferencesDialog> {
        self.auto_window()
            .and_then(|w| descendant::<ui::PreferencesDialog>(w.upcast_ref()))
    }

    fn auto_window(&self) -> Option<ui::Window> {
        self.windows()
            .into_iter()
            .find_map(|w| w.downcast::<ui::Window>().ok())
    }

    fn active_client(&self) -> Option<model::Client> {
        self.auto_window()?.client_manager_view().active_client()
    }

    fn active_client_id(&self) -> Option<ClientId> {
        self.active_client().map(|client| client.id())
    }

    /// The chat shown in the chat history, if any.
    fn open_chat(&self) -> Option<model::Chat> {
        self.auto_window()
            .and_then(|w| descendant::<ui::ChatHistory>(w.upcast_ref()))
            .and_then(|history| history.chat())
    }

    fn chat_history(&self) -> Option<ui::ChatHistory> {
        self.auto_window()
            .and_then(|w| descendant::<ui::ChatHistory>(w.upcast_ref()))
    }

    /// A loaded message of the open chat.
    fn open_chat_message(&self, id: i64) -> Option<model::Message> {
        self.open_chat()?.message(id)
    }

    fn active_session(&self) -> Option<model::ClientStateSession> {
        self.active_client()?
            .state()
            .and_downcast::<model::ClientStateSession>()
    }

    /// Clicks the avatar of the sender of the shown message `id`, as the
    /// release of a click or a tap on it does.
    fn auto_avatar_click(&self, id: i64) {
        let Some(history) = self.chat_history() else {
            log::warn!("auto-avatar-click: no chat history");
            return;
        };
        let avatar = descendants::<ui::MessageRow>(history.upcast_ref())
            .into_iter()
            .find(|row| {
                row.message()
                    .downcast_ref::<model::Message>()
                    .is_some_and(|message| message.id() == id)
            })
            .and_then(|row| descendant::<ui::Avatar>(row.upcast_ref()));
        let Some(click) = avatar.and_then(|avatar| {
            avatar
                .observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .find_map(|c| c.downcast::<gtk::GestureClick>().ok())
        }) else {
            log::warn!("auto-avatar-click: message {id} shows no avatar");
            return;
        };
        click.emit_by_name::<()>("released", &[&1i32, &0.0f64, &0.0f64]);
    }

    /// Opens the menu of a shown message of the open chat, as a tap does (or
    /// a right click on its first link, if `on_link`), and renders it to
    /// `<output_dir>/message-menu.png` once its reactions are in.
    fn auto_message_menu(&self, id: i64, on_link: bool) {
        let Some(history) = self.chat_history() else {
            log::warn!("auto-message-menu: no chat history");
            return;
        };
        let row = descendants::<ui::MessageRow>(history.upcast_ref())
            .into_iter()
            .find(|row| {
                row.message()
                    .downcast_ref::<model::Message>()
                    .is_some_and(|message| message.id() == id)
            });
        let Some(base) = row.and_then(|row| descendant::<ui::MessageBase>(row.upcast_ref())) else {
            log::warn!("auto-message-menu: message {id} is not shown");
            return;
        };
        if !on_link {
            base.open_menu();
        } else if !base.open_link_menu() {
            log::warn!("auto-link-menu: message {id} has no link");
            return;
        }

        let menu = history.message_menu().clone();
        let reactions = history.quick_reactions().clone();
        let mut tries = 0;
        glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
            tries += 1;
            if !reactions.is_visible() && tries < 30 {
                return glib::ControlFlow::Continue;
            }
            render_widget(menu.upcast_ref(), "message-menu");
            menu.popdown();
            glib::ControlFlow::Break
        });
    }

    /// Answers the shown alert dialog with `response`, as a click on its
    /// button does.
    fn auto_dialog_response(&self, response: &str) {
        let dialog = self
            .auto_window()
            .and_then(|window| descendant::<adw::AlertDialog>(window.upcast_ref()));
        match dialog {
            Some(dialog) if dialog.has_response(response) => {
                dialog.emit_by_name::<()>("response", &[&response]);
                dialog.close();
            }
            Some(_) => log::warn!("auto-dialog-response: the dialog has no response {response}"),
            None => log::warn!("auto-dialog-response: no dialog is shown"),
        }
    }

    /// The poll widget of a shown message of the open chat.
    fn message_poll(&self, id: i64) -> Option<ui::MessagePoll> {
        descendant::<ui::MessagePoll>(self.message_row(id)?.upcast_ref())
    }

    /// The row of a shown message of the open chat.
    fn message_row(&self, id: i64) -> Option<ui::MessageRow> {
        descendants::<ui::MessageRow>(self.chat_history()?.upcast_ref())
            .into_iter()
            .find(|row| {
                row.message()
                    .downcast_ref::<model::Message>()
                    .is_some_and(|message| message.id() == id)
            })
    }

    /// Opens the edit history of a shown message, as its menu item does,
    /// and writes the versions the dialog lists to `edit-history.txt` (one
    /// `<title>\t<subtitle>` line each), then closes the dialog.
    fn auto_edit_history(&self, id: i64) {
        let (Some(window), Some(row)) = (self.auto_window(), self.message_row(id)) else {
            log::warn!("auto-edit-history: message {id} is not shown");
            return;
        };
        if let Err(e) = row.activate_action("message-row.show-edit-history", None) {
            log::warn!("auto-edit-history: {e}");
            return;
        }

        let mut tries = 0;
        glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
            tries += 1;
            let Some(dialog) = window.visible_dialog() else {
                return if tries < 30 {
                    glib::ControlFlow::Continue
                } else {
                    log::warn!("auto-edit-history: no dialog");
                    glib::ControlFlow::Break
                };
            };
            let mut out = String::new();
            for row in descendants::<adw::ActionRow>(dialog.upcast_ref()) {
                out.push_str(&format!(
                    "{}\t{}\n",
                    row.title(),
                    row.subtitle().unwrap_or_default()
                ));
            }
            if out.is_empty() {
                if let Some(status) = descendant::<adw::StatusPage>(dialog.upcast_ref()) {
                    out.push_str(&format!("empty\t{}\n", status.title()));
                }
            }
            write_artifact("edit-history.txt", out.as_bytes());
            dialog.close();
            glib::ControlFlow::Break
        });
    }

    /// Renders the main window to `<output_dir>/<name>.png`, through the
    /// renderer of the window, so no compositor is needed.
    fn auto_screenshot(&self, name: &str) {
        let Some(window) = self.auto_window() else {
            log::warn!("auto-screenshot: no window");
            return;
        };
        let (width, height) = (window.width(), window.height());
        let Some(renderer) = window.native().and_then(|native| native.renderer()) else {
            log::warn!("auto-screenshot: window not realized");
            return;
        };

        // The paintable of a toplevel draws nothing, so its child is drawn.
        let Some(content) = window.child() else {
            log::warn!("auto-screenshot: the window is empty");
            return;
        };
        let paintable = gtk::WidgetPaintable::new(Some(&content));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, width as f64, height as f64);
        let Some(node) = snapshot.to_node() else {
            log::warn!("auto-screenshot: nothing to render");
            return;
        };
        let texture = renderer.render_texture(&node, None);
        write_artifact(&format!("{name}.png"), &texture.save_to_png_bytes());
    }

    /// Writes `<output_dir>/state.txt`: the state of the active client
    /// (`auth`, `session`, …), and the open chat with its loaded messages.
    fn auto_state(&self) {
        let mut out = String::new();
        let state = self
            .active_client()
            .and_then(|client| client.state())
            .map(|state| state.type_().name().to_owned())
            .unwrap_or_else(|| "none".to_owned());
        out.push_str(&format!("client-state\t{state}\n"));
        let ghost_mode = self
            .action_state("ghost-mode")
            .and_then(|state| state.get::<bool>())
            .unwrap_or_default();
        out.push_str(&format!("ghost-mode\t{ghost_mode}\n"));
        if let Some(window) = self.auto_window() {
            // The focused widget: its type and those of its parents.
            let focus =
                std::iter::successors(gtk::prelude::RootExt::focus(&window), |w| w.parent())
                    .take(3)
                    .map(|w| w.type_().name().to_owned())
                    .collect::<Vec<_>>()
                    .join("<");
            out.push_str(&format!("focus\t{focus}\n"));
            out.push_str(&format!(
                "window\t{}\t{}\t{}x{}\n",
                window.is_mapped(),
                window.child().is_some_and(|c| c.is_drawable()),
                window.width(),
                window.height()
            ));
        }

        // The page of the preferences, where its tabs are, and the names of
        // the tabs that do not fit.
        if let Some(dialog) = self.preferences_dialog() {
            let page = dialog.automation_page();
            let bar = descendant::<adw::ViewSwitcherBar>(dialog.upcast_ref());
            let at_bottom = bar.as_ref().is_some_and(|bar| bar.reveals());
            let cut = bar
                .filter(|_| at_bottom)
                .map(|bar| descendants::<gtk::Label>(bar.upcast_ref()))
                .unwrap_or_default()
                .into_iter()
                .filter(|label| label.is_mapped() && label.layout().is_ellipsized())
                .map(|label| label.text().to_string())
                .collect::<Vec<_>>()
                .join(",");
            let tabs = if at_bottom { "bottom" } else { "top" };
            out.push_str(&format!("preferences\t{page}\t{tabs}\t{cut}\n"));
        }

        // Whether the sidebar and the content are side by side, and, when
        // they are not (on a phone), whether the content is the one shown.
        if let Some(split_view) = self
            .auto_window()
            .and_then(|w| descendant::<adw::NavigationSplitView>(w.upcast_ref()))
        {
            out.push_str(&format!(
                "split\t{}\t{}\n",
                split_view.is_collapsed(),
                split_view.shows_content()
            ));
        }
        if let Some(sidebar) = self
            .auto_window()
            .and_then(|w| descendant::<ui::Sidebar>(w.upcast_ref()))
        {
            if let Some(tag) = sidebar.visible_page_tag() {
                out.push_str(&format!("sidebar-page\t{tag}\n"));
            }
            if let Some(chat) = sidebar.selected_chat() {
                out.push_str(&format!("selected-chat\t{}\n", chat.id()));
            }
            if let Some(list) = descendant::<ui::SidebarChatFolderBar>(sidebar.upcast_ref())
                .and_then(|bar| bar.selected_chat_list())
            {
                out.push_str(&format!("selected-folder\t{}\n", list.title()));
            }
            // The row of the folders or of the chats that has the focus.
            let row = sidebar
                .root()
                .and_then(|root| root.focus())
                .and_then(|focus| focus.first_child());
            if let Some(list) = row
                .and_downcast_ref::<ui::SidebarChatFolderRow>()
                .and_then(|row| row.chat_list())
            {
                out.push_str(&format!("sidebar-focus\tfolder\t{}\n", list.title()));
            } else if let Some(item) = row
                .and_downcast_ref::<ui::SidebarRow>()
                .and_then(|row| row.item())
            {
                out.push_str(&format!("sidebar-focus\tchat\t{}\n", item.chat_().id()));
            }
        }

        let history = self
            .auto_window()
            .and_then(|w| descendant::<ui::ChatHistory>(w.upcast_ref()));
        if let Some(chat) = history.as_ref().and_then(|h| h.chat()) {
            out.push_str(&format!("open-chat\t{}\t{}\n", chat.id(), chat.title()));
            let contact_ghost_mode = history.as_ref().is_some_and(|h| h.contact_ghost_mode());
            out.push_str(&format!("contact-ghost-mode\t{contact_ghost_mode}\n"));
            if let Some(topics) = chat.forum_topics() {
                for topic in topics.iter::<model::ForumTopic>().flatten() {
                    out.push_str(&format!(
                        "topic\t{}\t{}\t{}\t{}\t{}\n",
                        topic.id(),
                        topic.name(),
                        topic.unread_count(),
                        topic.unread_mention_count(),
                        topic.icon_custom_emoji_id()
                    ));
                }
            }
            if let Some(topic) = history.as_ref().and_then(|h| h.topic()) {
                out.push_str(&format!("open-topic\t{}\t{}\n", topic.id(), topic.name()));
            }
            if let Some((position, names)) = history.as_ref().and_then(|h| h.topics_bar()) {
                out.push_str(&format!("topics-bar\t{position}\t{names}\n"));
            }
            if let Some(view) = self
                .auto_window()
                .and_then(|w| descendant::<ui::Content>(w.upcast_ref()))
                .and_then(|c| descendant::<adw::NavigationView>(c.upcast_ref()))
                .and_then(|v| v.visible_page())
                .and_then(|p| p.tag())
            {
                out.push_str(&format!("content-page\t{view}\n"));
            }
            if let Some(entry) = self.auto_composer() {
                out.push_str(&format!("composer\t{}\n", entry.auto_state()));
            }
            if let Some(entry) = self.auto_composer() {
                out.push_str(&format!(
                    "composer-text\t{}\n",
                    entry.text().replace('\n', "\\n")
                ));
            }
            if let Some(bar) = self
                .auto_window()
                .and_then(|w| descendant::<ui::ChatActionBar>(w.upcast_ref()))
            {
                out.push_str(&format!("action-bar\t{}\n", bar.auto_state()));
                out.push_str(&format!("dictation\t{}\n", bar.dictation_state()));
            }
            if let Some(notice) = self
                .auto_window()
                .and_then(|w| descendant::<ui::ChatActionBar>(w.upcast_ref()))
                .and_then(|bar| bar.auto_delete_notice())
            {
                out.push_str(&format!("auto-delete-notice\t{notice}\n"));
            }
            if let Some(keeps) = self
                .auto_window()
                .and_then(|w| descendant::<ui::ChatActionBar>(w.upcast_ref()))
                .and_then(|bar| bar.keeps_history_switch())
            {
                out.push_str(&format!("keep-history-switch\t{keeps}\n"));
            }
            if let Some(model) = chat.history() {
                out.push_str(&format!(
                    "history\t{}\t{}\n",
                    model.at_newest(),
                    model.anchor()
                ));
                for i in 0..model.n_items() {
                    let Some(item) = model.item(i).and_downcast::<model::ChatHistoryItem>() else {
                        continue;
                    };
                    if let Some(message) = item.message() {
                        out.push_str(&format!(
                            "message\t{}\t{}\n",
                            message.id(),
                            crate::strings::message_content(message)
                        ));
                        let reactions: Vec<String> = message
                            .interaction_info()
                            .reactions()
                            .0
                            .iter()
                            .map(|r| {
                                format!(
                                    "{}{}{}",
                                    model::reaction_key(&r.r#type),
                                    r.total_count,
                                    if r.is_chosen { "*" } else { "" }
                                )
                            })
                            .collect();
                        out.push_str(&format!(
                            "reactions\t{}\t{}\n",
                            message.id(),
                            reactions.join(",")
                        ));
                        out.push_str(&format!(
                            "can-edit\t{}\t{}\n",
                            message.id(),
                            message.can_be_edited()
                        ));
                        out.push_str(&format!(
                            "archive\t{}\t{}\t{}\n",
                            message.id(),
                            if message.is_deleted() { "deleted" } else { "-" },
                            if message.is_edited() { "edited" } else { "-" },
                        ));
                    }
                }
            }
        }

        if let Some(history) = self.chat_history() {
            // The shown animated stickers and emoji, with their skin tones.
            for row in descendants::<ui::MessageRow>(history.upcast_ref()) {
                let Ok(message) = row.message().downcast::<model::Message>() else {
                    continue;
                };
                for animation in descendants::<rlt::Animation>(row.upcast_ref()) {
                    let skin_tone = animation
                        .skin_tone()
                        .map_or_else(|| "none".to_owned(), |tone| format!("{tone:?}"));
                    out.push_str(&format!("animation\t{}\t{skin_tone}\n", message.id()));
                }
                // The shown polls, as `MessagePoll::automation_state`.
                for poll in descendants::<ui::MessagePoll>(row.upcast_ref()) {
                    out.push_str(&format!(
                        "poll\t{}\t{}\n",
                        message.id(),
                        poll.automation_state()
                    ));
                }
                // The shown gifts, with their markup in one line.
                for gift in descendants::<ui::MessageGift>(row.upcast_ref()) {
                    out.push_str(&format!(
                        "message-gift\t{}\t{}\n",
                        message.id(),
                        gift.automation_state()
                    ));
                }
                // The shown voice notes: the transcript button and the text.
                for voice_note in descendants::<ui::MessageVoiceNote>(row.upcast_ref()) {
                    out.push_str(&format!(
                        "voice\t{}\t{}\n",
                        message.id(),
                        voice_note.automation_state()
                    ));
                }
                // The inline playback of the shown GIFs.
                for tile in descendants::<ui::MediaVideoTile>(row.upcast_ref()) {
                    if tile.is_animation() {
                        out.push_str(&format!(
                            "gif\t{}\t{}\t{}\t{}\t{}\n",
                            message.id(),
                            tile.playback_state(),
                            if tile.is_visible_on_screen() {
                                "visible"
                            } else {
                                "hidden"
                            },
                            if tile.is_preview_shown() {
                                "preview"
                            } else {
                                "stream"
                            },
                            tile.preview_width(),
                        ));
                    }
                }
            }

            // The photos: the message, the width of what is shown in pixels.
            for tile in descendants::<ui::MediaPhotoTile>(history.upcast_ref()) {
                if let Some(message) = tile.message() {
                    out.push_str(&format!(
                        "photo\t{}\t{}\n",
                        message.id(),
                        tile.preview_width()
                    ));
                }
            }

            let ids: Vec<String> = history
                .selection()
                .ids()
                .iter()
                .map(|id| id.to_string())
                .collect();
            out.push_str(&format!(
                "selection\t{}\t{}\n",
                history.selection().active(),
                ids.join(",")
            ));
            out.push_str(&format!(
                "selection-title\t{}\n",
                history.selection_title_text()
            ));
            out.push_str(&format!(
                "bottom-bar\t{}\n",
                history.bottom_page().unwrap_or_default()
            ));
            let mut text_views = 0;
            walk(history.upcast_ref(), &mut |widget| {
                // The composer is an editable text view as well
                if widget
                    .downcast_ref::<gtk::TextView>()
                    .is_some_and(|view| !view.is_editable())
                {
                    text_views += 1;
                }
            });
            out.push_str(&format!("selected-text-view\t{text_views}\n"));
        }

        // The page of the open media viewer that is on screen: its message,
        // the width of its picture in pixels, and whether it has the download
        // button.
        if let Some((id, page)) = self
            .auto_window()
            .and_then(|w| descendant::<ui::MediaViewer>(w.upcast_ref()))
            .filter(|viewer| viewer.is_open())
            .and_then(|viewer| viewer.shown_page())
        {
            out.push_str(&format!(
                "viewer\t{id}\t{}\t{}\n",
                page.picture_width(),
                page.shows_download_button()
            ));
        }

        // What the chat history shows: the pictures with content and the
        // replies with the text of their target.
        if let Some(history) = self
            .auto_window()
            .and_then(|w| descendant::<ui::ChatHistory>(w.upcast_ref()))
        {
            let mut pictures = 0;
            let mut downloads = 0;
            let mut replies = vec![];
            walk(history.upcast_ref(), &mut |widget| {
                if widget
                    .downcast_ref::<ui::MediaPhotoTile>()
                    .is_some_and(|tile| tile.offers_download())
                {
                    downloads += 1;
                }
                if let Some(picture) = widget.downcast_ref::<gtk::Picture>() {
                    if picture.paintable().is_some() {
                        pictures += 1;
                    }
                }
                if widget.is::<ui::MessageReply>() {
                    let mut texts = vec![];
                    walk(widget, &mut |w| {
                        if let Some(label) = w.downcast_ref::<gtk::Label>() {
                            if !label.text().is_empty() {
                                texts.push(label.text().to_string());
                            }
                        }
                    });
                    replies.push(texts.join(" | "));
                }
            });
            let deleted_rows = descendants::<ui::MessageRow>(history.upcast_ref())
                .iter()
                .filter(|row| row.has_css_class("deleted-message"))
                .count();
            out.push_str(&format!("deleted-rows\t{deleted_rows}\n"));
            out.push_str(&format!("pictures\t{pictures}\n"));
            out.push_str(&format!("download-offers\t{downloads}\n"));
            {
                let adj = history.scrolled_window().vadjustment();
                out.push_str(&format!("filling\t{}\n", history.is_filling()));
                out.push_str(&format!(
                    "scroll\t{}\t{}\t{}\n",
                    adj.value(),
                    adj.page_size(),
                    adj.upper()
                ));
            }
            out.push_str(&format!(
                "focused-message\t{}\n",
                history.focused_message_id().unwrap_or_default()
            ));
            // The corner buttons: whether scroll-down is shown, its unread
            // count, and the unread mentions of the mention button.
            let (scroll_down, unread, mentions) = history.corner_buttons();
            out.push_str(&format!("corner\t{scroll_down}\t{unread}\t{mentions}\n"));
            // The pinned message bar: shown, its message, its title.
            let (shown, pinned_id, title) = history.pinned_bar().state();
            out.push_str(&format!("pinned\t{shown}\t{pinned_id}\t{title}\n"));
            // The search in the chat, and its results.
            let (search, results) = history.auto_search_state();
            out.push_str(&format!("chat-search\t{search}\n"));
            for (id, sender, text) in results {
                out.push_str(&format!("chat-search-result\t{id}\t{sender}\t{text}\n"));
            }
            for reply in replies {
                out.push_str(&format!("reply\t{reply}\n"));
            }
        }
        if let Some(window) = self.auto_contacts_window() {
            for name in window.contact_names() {
                out.push_str(&format!("contact\t{name}\n"));
            }
        }
        if let Some(search) = self
            .auto_window()
            .and_then(|w| descendant::<ui::SidebarSearch>(w.upcast_ref()))
        {
            for name in search.result_names() {
                out.push_str(&format!("search\t{name}\n"));
            }
        }
        if let Some(window) = self.auto_window() {
            walk(window.upcast_ref(), &mut |widget| {
                if widget.type_().name() == "AdwToastWidget" {
                    let texts: Vec<String> = descendants::<gtk::Label>(widget)
                        .iter()
                        .map(|label| label.label().to_string())
                        .filter(|text| !text.is_empty())
                        .collect();
                    out.push_str(&format!("toast\t{}\n", texts.join("\t")));
                }
            });
        }
        // The alert dialog waiting for an answer, see `auto_dialog_response`.
        if let Some(alert) = self
            .auto_window()
            .and_then(|window| descendant::<adw::AlertDialog>(window.upcast_ref()))
        {
            out.push_str(&format!("alert\t{}\n", alert.heading().unwrap_or_default()));
        }
        // The details of a gift, over the chat or the profile.
        if let Some(window) = self.auto_window() {
            for dialog in descendants::<adw::Dialog>(window.upcast_ref()) {
                if dialog.has_css_class("gift-details") {
                    out.push_str(&format!("gift-details\t{}\n", dialog.title()));
                }
            }
        }
        if let Some(dialog) = self.info_dialog() {
            if let Some(chat) = dialog.chat() {
                out.push_str(&format!("profile\t{}\n", chat.id()));
            }
            out.push_str(&dialog.automation_state());
        }
        if let Some(dialog) = self.new_chat_dialog() {
            out.push_str(&format!(
                "new-chat\t{:?}\t{}\t{}\n",
                dialog.kind(),
                dialog.page().unwrap_or_default(),
                dialog.contacts_loaded()
            ));
        }
        write_artifact("state.txt", out.as_bytes());
    }

    /// Scrolls the chat history to `fraction` of its range: 0 is the
    /// oldest loaded message, 1 the newest, as a user dragging it would.
    fn auto_scroll(&self, fraction: f64) {
        let Some(history) = self
            .auto_window()
            .and_then(|w| descendant::<ui::ChatHistory>(w.upcast_ref()))
        else {
            log::warn!("auto-scroll: no chat history");
            return;
        };
        // As a scroll of the user, it stops the slide to a new message.
        history.stop_slide();
        let adj = history.scrolled_window().vadjustment();
        adj.set_value((adj.upper() - adj.page_size()) * fraction.clamp(0.0, 1.0));
    }

    /// Activates an action of the chat history, as its buttons do:
    /// `scroll-down` and `scroll-to-mention` (the message id is ignored),
    /// `jump-to-message` or `reply`.
    fn auto_history_action(&self, name: &str, message_id: i64) {
        let Some(history) = self
            .auto_window()
            .and_then(|w| descendant::<ui::ChatHistory>(w.upcast_ref()))
        else {
            log::warn!("auto-history-action: no chat history");
            return;
        };
        let parameter = matches!(
            name,
            "jump-to-message" | "reply" | "save-message" | "toggle-selection"
        )
        .then(|| message_id.to_variant());
        if let Err(e) = history.activate_action(&format!("chat-history.{name}"), parameter.as_ref())
        {
            log::warn!("auto-history-action: {e}");
        }
    }

    /// Copies the selection like the Copy button of the selection bar and
    /// writes the copied text to `copied.txt`.
    fn auto_copy_selected(&self) {
        match self.chat_history() {
            Some(history) => write_artifact("copied.txt", history.copy_selected().as_bytes()),
            None => log::warn!("auto-copy-selected: no chat history"),
        }
    }

    /// Deletes the selection as the delete dialog does after the choice.
    fn auto_delete_selected(&self, revoke: bool) {
        match self.chat_history() {
            Some(history) => history.delete_selected(revoke),
            None => log::warn!("auto-delete-selected: no chat history"),
        }
    }

    /// Forwards the selection to the chat, without the chat picker.
    fn auto_forward_selected(&self, chat_id: ChatId) {
        let (Some(history), Some(session)) = (self.chat_history(), self.active_session()) else {
            log::warn!("auto-forward-selected: no chat history");
            return;
        };
        let Some(chat) = session.try_chat(chat_id) else {
            log::warn!("auto-forward-selected: unknown chat {chat_id}");
            return;
        };
        utils::spawn(async move { history.forward_selected_to(&chat).await });
    }

    /// Turns the "Keep history" switch of the open chat on or off, as a click
    /// would.
    fn auto_keep_history(&self, keep: bool) {
        let Some(bar) = self
            .auto_window()
            .and_then(|w| descendant::<ui::ChatActionBar>(w.upcast_ref()))
        else {
            log::warn!("auto-keep-history: no chat action bar");
            return;
        };
        bar.set_keeps_history_switch(keep);
    }

    /// Writes what the delete dialog would offer for the selection to
    /// `delete-options.txt`.
    fn auto_delete_options(&self) {
        let Some(history) = self.chat_history() else {
            log::warn!("auto-delete-options: no chat history");
            return;
        };
        utils::spawn(async move {
            let (me, everyone) = history.delete_options().await;
            write_artifact(
                "delete-options.txt",
                format!("me\t{me}\neveryone\t{everyone}\n").as_bytes(),
            );
        });
    }

    /// Opens the dialog that creates a `group` or a `channel`, as the
    /// items of the main menu do; its state is in state.txt.
    fn auto_new_chat(&self, kind: &str) {
        let Some(session) = self
            .auto_window()
            .and_then(|w| descendant::<ui::Session>(w.upcast_ref()))
        else {
            log::warn!("auto-new-chat: no session");
            return;
        };
        if let Err(e) = session.activate_action(&format!("session.new-{kind}"), None) {
            log::warn!("auto-new-chat: {e}");
        }
    }

    fn new_chat_dialog(&self) -> Option<ui::NewChatDialog> {
        self.auto_window()
            .and_then(|w| descendant::<ui::NewChatDialog>(w.upcast_ref()))
    }

    /// Chooses the `members` of a new group, fills in the name and the
    /// description and creates the chat, as the user does in the dialog.
    fn auto_new_chat_create(&self, title: &str, description: &str, members: &[i64]) {
        let Some(dialog) = self.new_chat_dialog() else {
            log::warn!("auto-new-chat-create: no dialog");
            return;
        };
        for id in members {
            if !dialog.toggle_member(*id) {
                log::warn!("auto-new-chat-create: {id} is not a contact");
            }
        }
        if dialog.page().as_deref() == Some("members") {
            if let Err(e) = dialog.activate_action("new-chat.next", None) {
                log::warn!("auto-new-chat-create: {e}");
            }
        }
        dialog.set_details(title, description);
        if let Err(e) = dialog.activate_action("new-chat.create", None) {
            log::warn!("auto-new-chat-create: {e}");
        }
    }

    /// Opens the contacts window, as the Contacts item of the main menu does.
    fn auto_show_contacts(&self) {
        match self
            .auto_window()
            .and_then(|w| descendant::<ui::Session>(w.upcast_ref()))
        {
            Some(session) => {
                if let Err(e) = session.activate_action("session.show-contacts", None) {
                    log::warn!("auto-show-contacts: {e}");
                }
            }
            None => log::warn!("auto-show-contacts: no session"),
        }
    }

    /// The open contacts window, which is not one of the windows of the
    /// application.
    fn auto_contacts_window(&self) -> Option<ui::ContactsWindow> {
        let toplevels = gtk::Window::toplevels();
        (0..toplevels.n_items())
            .filter_map(|i| toplevels.item(i).and_downcast::<ui::ContactsWindow>())
            .find(|w| w.is_visible())
    }

    /// Activates the contact listed as `name` in the contacts window, as a
    /// click or a tap on its row does.
    fn auto_contacts_activate(&self, name: &str) {
        match self.auto_contacts_window() {
            Some(window) => {
                if !window.activate_contact(name) {
                    log::warn!("auto-contacts-activate: no contact {name}");
                }
            }
            None => log::warn!("auto-contacts-activate: no contacts window"),
        }
    }

    /// Opens the search of the sidebar, as the search button does.
    fn auto_begin_search(&self) {
        match self
            .auto_window()
            .and_then(|w| descendant::<ui::Session>(w.upcast_ref()))
        {
            Some(session) => session.begin_chats_search(),
            None => log::warn!("auto-begin-search: no session"),
        }
    }

    /// Searches for `query` in the sidebar; the results are in state.txt.
    fn auto_search(&self, query: &str) {
        match self
            .auto_window()
            .and_then(|w| descendant::<ui::SidebarSearch>(w.upcast_ref()))
        {
            Some(search) => search.set_query(query),
            None => log::warn!("auto-search: no search"),
        }
    }

    /// Activates the search result listed as `name`, as a click or a tap on
    /// its row does.
    fn auto_search_activate(&self, name: &str) {
        match self
            .auto_window()
            .and_then(|w| descendant::<ui::SidebarSearch>(w.upcast_ref()))
        {
            Some(search) => {
                if !search.activate_result(name) {
                    log::warn!("auto-search-activate: no result {name}");
                }
            }
            None => log::warn!("auto-search-activate: no search"),
        }
    }

    /// Sends the file at `path` to the open chat as a photo, or as a file,
    /// through the window that the attach button opens.
    fn auto_send_file(&self, path: String, as_file: bool) {
        let (Some(window), Some(chat)) = (self.auto_window(), self.open_chat()) else {
            log::warn!("auto-send-file: no open chat");
            return;
        };
        let send_window =
            ui::SendMediaWindow::new(window.upcast_ref(), &chat, None, vec![path], None);
        utils::spawn(async move { send_window.send(as_file).await });
    }

    /// Registers the new account of the login with the given name.
    fn auto_submit_registration(&self, first_name: String, last_name: String) {
        let Some(registration) = self
            .active_client()
            .and_then(|client| client.state())
            .and_downcast::<model::ClientStateAuth>()
            .and_then(|auth| auth.state())
            .and_downcast::<model::ClientStateAuthRegistration>()
        else {
            log::warn!("auto-submit-registration: no registration");
            return;
        };
        utils::spawn(async move {
            if let Err(e) = registration.send_registration(first_name, last_name).await {
                log::warn!("auto-submit-registration failed: {e:?}");
            }
        });
    }

    /// Clicks the photos of the chat history that offer a download.
    fn auto_download_media(&self) {
        let Some(history) = self
            .auto_window()
            .and_then(|w| descendant::<ui::ChatHistory>(w.upcast_ref()))
        else {
            log::warn!("auto-download-media: no chat history");
            return;
        };
        walk(history.upcast_ref(), &mut |widget| {
            if let Some(tile) = widget.downcast_ref::<ui::MediaPhotoTile>() {
                if tile.offers_download() {
                    tile.click_download();
                }
            }
        });
    }

    /// Clicks the photo of the message with the given id, through the click
    /// gesture of its tile.
    fn auto_click_photo(&self, message_id: i64) {
        let tile = self.chat_history().and_then(|history| {
            descendants::<ui::MediaPhotoTile>(history.upcast_ref())
                .into_iter()
                .find(|tile| tile.message().is_some_and(|m| m.id() == message_id))
        });
        match tile {
            Some(tile) => tile.click(),
            None => log::warn!("auto-click-photo: no photo of message {message_id}"),
        }
    }

    /// Clicks the animations (GIFs) of the chat history, through the click
    /// gesture of their tiles.
    fn auto_click_animations(&self) {
        let Some(history) = self.chat_history() else {
            log::warn!("auto-click-animations: no chat history");
            return;
        };
        walk(history.upcast_ref(), &mut |widget| {
            if let Some(tile) = widget.downcast_ref::<ui::MediaVideoTile>() {
                if tile.is_animation() {
                    tile.click();
                }
            }
        });
    }

    /// Writes the main chat list (`<id>\t<title>\t<unread>`) to
    /// `<output_dir>/chats.txt`.
    fn auto_list_chats(&self) {
        let Some(session) = self.active_session() else {
            log::warn!("auto-list-chats: no active session");
            return;
        };
        let list = session.main_chat_list();
        let mut out = String::new();
        for i in 0..list.n_items() {
            if let Some(item) = list.item(i).and_downcast::<model::ChatListItem>() {
                let chat = item.chat_();
                out.push_str(&format!(
                    "{}\t{}\t{}\n",
                    chat.id(),
                    chat.title(),
                    chat.unread_count()
                ));
            }
        }
        write_artifact("chats.txt", out.as_bytes());
    }

    /// Writes the chat lists, the main one and the folders in the order of
    /// the folder bar, then the archive, to `<output_dir>/folders.txt`:
    /// `<main|archive|folder id>\t<title>\t<counter>\t<chats>`, where the
    /// counter is the one the list shows and the chats are the ids, joined
    /// by commas, of its rows that show a badge.
    fn auto_list_folders(&self) {
        let Some(session) = self.active_session() else {
            log::warn!("auto-list-folders: no active session");
            return;
        };
        let mut lists: Vec<model::ChatList> = session
            .chat_folder_list()
            .iter::<model::ChatList>()
            .flatten()
            .collect();
        lists.push(session.archive_chat_list());

        let mut out = String::new();
        for list in lists {
            let kind = match list.list_type().0 {
                tdlib::enums::ChatList::Main => "main".to_owned(),
                tdlib::enums::ChatList::Archive => "archive".to_owned(),
                tdlib::enums::ChatList::Folder(folder) => folder.chat_folder_id.to_string(),
            };
            let with_badge: Vec<String> = list
                .chats_with_badge()
                .iter()
                .map(|chat| chat.id().to_string())
                .collect();
            out.push_str(&format!(
                "{kind}\t{}\t{}\t{}\n",
                list.title(),
                list.unread_chat_count(),
                with_badge.join(",")
            ));
        }
        write_artifact("folders.txt", out.as_bytes());
    }

    fn auto_open_chat(&self, chat_id: ChatId) {
        let (Some(window), Some(client_id)) = (self.auto_window(), self.active_client_id()) else {
            log::warn!("auto-open-chat: no active client");
            return;
        };
        window.select_chat(client_id, chat_id);
        // As a tap on the row of the chat does, which also shows the chat
        // when the window is as narrow as a phone.
        if let Some(split_view) = descendant::<adw::NavigationSplitView>(window.upcast_ref()) {
            split_view.set_show_content(true);
        }
    }

    /// Opens the topic `topic_id` of the open forum, as a click on its row
    /// in the topic list does.
    fn auto_open_topic(&self, topic_id: i32) {
        let Some(window) = self.auto_window() else {
            return;
        };
        let Some(content) = descendant::<ui::Content>(window.upcast_ref()) else {
            return;
        };
        match content
            .chat()
            .and_then(|chat| chat.forum_topics())
            .and_then(|topics| topics.topic(topic_id))
        {
            Some(topic) => content.open_topic(&topic),
            None => log::warn!("auto-open-topic: no topic {topic_id}"),
        }
    }

    /// Goes back from the messages of a topic to the topic list, as the back
    /// button does.
    fn auto_back(&self) {
        let Some(window) = self.auto_window() else {
            return;
        };
        if let Some(view) = descendant::<ui::Content>(window.upcast_ref())
            .and_then(|c| descendant::<adw::NavigationView>(c.upcast_ref()))
        {
            view.pop();
        }
    }

    /// Types `text` into the composer of the open chat and sends it.
    fn auto_composer(&self) -> Option<ui::MessageEntry> {
        let window = self.auto_window()?;
        let bar = descendant::<ui::ChatActionBar>(window.upcast_ref())?;
        descendant::<ui::MessageEntry>(bar.upcast_ref())
    }

    /// Types `text` into the composer at the cursor, without sending it.
    fn auto_composer_text(&self, text: String) {
        let Some(entry) = self.auto_composer() else {
            log::warn!("auto-composer-text: no composer");
            return;
        };
        entry.auto_type(&text);
    }

    /// Opens the menu of the composer as a long press in its middle does.
    fn auto_composer_menu(&self) {
        let Some(entry) = self.auto_composer() else {
            log::warn!("auto-composer-menu: no composer");
            return;
        };
        entry.long_press_at_middle();
    }

    fn auto_send_text(&self, text: String) {
        let Some(window) = self.auto_window() else {
            return;
        };
        let Some(bar) = descendant::<ui::ChatActionBar>(window.upcast_ref()) else {
            log::warn!("auto-send-text: no chat is open");
            return;
        };
        let Some(entry) = descendant::<ui::MessageEntry>(bar.upcast_ref()) else {
            log::warn!("auto-send-text: no composer");
            return;
        };
        entry.set_formatted_text(Some(model::BoxedFormattedText(
            tdlib::types::FormattedText {
                text,
                entities: vec![],
            },
        )));
        if let Err(e) = bar.activate_action("chat-action-bar.send-message", None) {
            log::warn!("auto-send-text: {e}");
        }
    }

    fn auto_submit_phone(&self, phone_number: String) {
        let Some(client_id) = self.active_client_id() else {
            return;
        };
        utils::spawn(async move {
            if let Err(e) =
                tdlib::functions::set_authentication_phone_number(phone_number, None, client_id)
                    .await
            {
                log::warn!("auto-submit-phone failed: {e:?}");
            }
        });
    }

    fn auto_submit_code(&self, code: String) {
        let Some(client_id) = self.active_client_id() else {
            return;
        };
        utils::spawn(async move {
            if let Err(e) = tdlib::functions::check_authentication_code(code, client_id).await {
                log::warn!("auto-submit-code failed: {e:?}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifacts_stay_in_the_output_directory() {
        assert!(is_artifact_name("profile-desktop.png"));
        assert!(is_artifact_name("state.txt"));
        for name in [
            "",
            "../x.png",
            "/tmp/x.png",
            "a/b.png",
            ".hidden",
            "..",
            "x\\y",
        ] {
            assert!(!is_artifact_name(name), "{name:?}");
        }
    }
}
