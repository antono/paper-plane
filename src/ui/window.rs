use std::cell::OnceCell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::subclass::prelude::*;
use gettextrs::gettext;
use glib::clone;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk::CompositeTemplate;

use crate::config;
use crate::model;
use crate::strings;
use crate::types::ChatId;
use crate::types::ClientId;
use crate::ui;
use crate::ui::texture_loader;
use crate::utils;
use crate::Application;

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/window.ui")]
    pub(crate) struct Window {
        pub(super) settings: utils::PaperPlaneSettings,
        pub(super) notifier: OnceCell<Rc<Notifier>>,
        #[template_child]
        pub(super) toast_overlay: TemplateChild<adw::ToastOverlay>,
        #[template_child]
        pub(super) client_manager_view: TemplateChild<ui::ClientManagerView>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Window {
        const NAME: &'static str = "PaplWindow";
        type Type = super::Window;
        type ParentType = adw::ApplicationWindow;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_callbacks();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for Window {
        fn constructed(&self) {
            self.parent_constructed();

            let obj = &*self.obj();

            obj.client_manager_view()
                .client_manager()
                .connect_update_notification_group(clone!(
                    #[weak]
                    obj,
                    move |_, notification_group, session| {
                        obj.handle_notifications(notification_group, session);
                    }
                ));

            // Devel profile
            if config::PROFILE == "Devel" {
                obj.add_css_class("devel");
            }

            // Load latest window state
            obj.load_window_size();

            // Swiping the application away from the recent ones of Android
            // closes the window without a request, while the process keeps
            // running: hidden, the window can be shown again.
            obj.set_hide_on_close(cfg!(target_os = "android"));
        }
    }

    impl WidgetImpl for Window {}

    impl WindowImpl for Window {
        // Save window state on delete event
        fn close_request(&self) -> glib::Propagation {
            // The back button of Android closes the window: it goes back a
            // step instead, and with nothing left to go back to, puts the
            // application in the background as other applications do.
            if cfg!(target_os = "android") {
                let obj = self.obj();
                if let Some(dialog) = adw::prelude::AdwApplicationWindowExt::visible_dialog(&*obj) {
                    adw::prelude::AdwDialogExt::close(&dialog);
                } else if !obj
                    .client_manager_view()
                    .session()
                    .is_some_and(|session| session.navigate_back())
                {
                    obj.minimize();
                }
                return glib::Propagation::Stop;
            }

            if let Err(err) = self.obj().save_window_size() {
                log::warn!("Failed to save window state, {}", err);
            }

            // If 'Run in Background' is enabled, keep the app alive in the
            // background by hiding the window instead of closing it, so that
            // notifications can still be received.
            // MCP clients keep using the account while connected; the
            // application quits after the last one leaves.
            let keep_for_mcp = crate::mcp::connection_count() > 0;
            if self.settings.boolean("run-in-background") || keep_for_mcp {
                let app = self
                    .obj()
                    .application()
                    .unwrap()
                    .downcast::<Application>()
                    .unwrap();
                if self.settings.boolean("run-in-background") {
                    app.enter_background();
                } else {
                    app.keep_for_mcp();
                }

                self.obj().set_visible(false);

                // Close the viewed chat in TDLib so that notifications are
                // created for it while no chat is being viewed.
                self.obj().client_manager_view().set_chats_open(false);
                log::debug!("Window hidden, running in the background");

                glib::Propagation::Stop
            } else {
                crate::mcp::shutdown();
                // Let TDLib save its state and stop before the process exits
                self.obj()
                    .client_manager_view()
                    .client_manager()
                    .close_all();

                // Pass close request on to the parent
                self.parent_close_request()
            }
        }
    }

    impl ApplicationWindowImpl for Window {}
    impl AdwApplicationWindowImpl for Window {}

    #[gtk::template_callbacks]
    impl Window {
        #[template_callback]
        fn on_notify_is_active(&self) {
            self.obj().client_manager_view().set_active_client_online();
        }
    }
}

glib::wrapper! {
    pub(crate) struct Window(ObjectSubclass<imp::Window>)
        @extends gtk::Widget, gtk::Window, gtk::ApplicationWindow, adw::ApplicationWindow,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager, gio::ActionMap, gio::ActionGroup;
}

impl Window {
    pub(crate) fn new(app: &Application) -> Self {
        glib::Object::builder().property("application", app).build()
    }

    /// Shows `toast` over the content of the window.
    pub(crate) fn add_toast(&self, toast: adw::Toast) {
        self.imp().toast_overlay.add_toast(toast);
    }

    pub(crate) fn select_chat(&self, client_id: ClientId, chat_id: ChatId) {
        self.client_manager_view().select_chat(client_id, chat_id);
    }

    pub(crate) fn client_manager_view(&self) -> &ui::ClientManagerView {
        &self.imp().client_manager_view
    }

    fn handle_notifications(
        &self,
        notification_group: model::BoxedUpdateNotificationGroup,
        session: &model::ClientStateSession,
    ) {
        handle_notification_group(notification_group.0, session, &self.notifier());
    }

    /// Marks a chat as read up to the given message, for the "Mark as Read"
    /// button of a notification: the chat does not need to be opened.
    pub(crate) fn mark_chat_read(&self, client_id: ClientId, chat_id: ChatId, message_id: i64) {
        self.notifier()
            .withdraw(&chat_notification_id(client_id, chat_id));

        utils::spawn(async move {
            if let Err(e) =
                tdlib::functions::view_messages(chat_id, vec![message_id], None, true, client_id)
                    .await
            {
                log::warn!("Failed to mark chat {chat_id} as read: {e:?}");
            }
        });
    }

    fn notifier(&self) -> Rc<Notifier> {
        self.imp()
            .notifier
            .get_or_init(|| {
                let send_window = self.downgrade();
                let withdraw_window = self.downgrade();
                Rc::new(Notifier::new(
                    move |id, notification| {
                        if let Some(window) = send_window.upgrade() {
                            window.send_notification(id, notification);
                        }
                    },
                    move |id| {
                        if let Some(window) = withdraw_window.upgrade() {
                            window.withdraw_notification(id);
                        }
                    },
                ))
            })
            .clone()
    }

    #[cfg(not(target_os = "android"))]
    fn send_notification(&self, id: &str, notification: &ChatNotification) {
        if let Some(app) = self.application() {
            app.send_notification(Some(id), &notification.to_gio());
        }
    }

    #[cfg(not(target_os = "android"))]
    fn withdraw_notification(&self, id: &str) {
        if let Some(app) = self.application() {
            app.withdraw_notification(id);
        }
    }

    #[cfg(target_os = "android")]
    fn send_notification(&self, id: &str, notification: &ChatNotification) {
        let icon = notification.icon.borrow();
        let icon = icon.as_ref().map(|texture| texture.save_to_png_bytes());
        crate::android_notifications::show(&crate::android_notifications::ChatNotification {
            tag: id,
            title: &notification.title,
            body: &notification.body,
            silent: notification.silent,
            icon: icon.as_deref(),
            account: &notification.account,
            chat_id: notification.chat_id,
            message_id: notification.message_id,
        });
    }

    #[cfg(target_os = "android")]
    fn withdraw_notification(&self, id: &str) {
        crate::android_notifications::withdraw(id);
    }

    pub(crate) fn save_window_size(&self) -> Result<(), glib::BoolError> {
        let imp = self.imp();

        let (width, height) = self.default_size();
        imp.settings.set_int("window-width", width)?;
        imp.settings.set_int("window-height", height)?;

        imp.settings
            .set_boolean("is-maximized", self.is_maximized())?;

        Ok(())
    }

    fn load_window_size(&self) {
        let imp = self.imp();

        let width = imp.settings.int("window-width");
        let height = imp.settings.int("window-height");
        self.set_default_size(width, height);

        let is_maximized = imp.settings.boolean("is-maximized");
        if is_maximized {
            self.maximize();
        }
    }
}

/// The id under which the notification of a chat is shown. Using one id per
/// chat makes a new message replace the previous notification instead of
/// piling up, like the Telegram client on Android.
fn chat_notification_id(client_id: ClientId, chat_id: ChatId) -> String {
    format!("chat-{client_id}-{chat_id}")
}

/// A notification of a chat, sent with GLib or, on Android, with Java.
#[derive(Debug)]
pub(crate) struct ChatNotification {
    title: String,
    body: String,
    #[cfg_attr(target_os = "android", allow(dead_code))]
    client_id: ClientId,
    chat_id: ChatId,
    /// The message to mark the chat as read up to.
    message_id: Option<i64>,
    icon: RefCell<Option<gdk::Texture>>,
    /// Whether it makes no sound. Desktops decide that themselves.
    #[cfg(target_os = "android")]
    silent: bool,
    /// The directory name of the session.
    #[cfg(target_os = "android")]
    account: String,
}

impl ChatNotification {
    #[cfg(not(target_os = "android"))]
    fn to_gio(&self) -> gio::Notification {
        let notification = gio::Notification::new(&self.title);
        notification.set_body(Some(&self.body));
        let chat_target = (self.client_id, self.chat_id).to_variant();
        notification.set_default_action_and_target_value("app.select-chat", Some(&chat_target));
        if let Some(message_id) = self.message_id {
            notification.add_button_with_target_value(
                &gettext("Mark as Read"),
                "app.mark-chat-read",
                Some(&(self.client_id, self.chat_id, message_id).to_variant()),
            );
        }
        notification.add_button_with_target_value(
            &gettext("Open"),
            "app.select-chat",
            Some(&chat_target),
        );
        if let Some(icon) = &*self.icon.borrow() {
            notification.set_icon(icon);
        }
        notification
    }
}

/// Sends a notification under the given id.
type SendNotification = dyn Fn(&str, &ChatNotification);

/// Sends and withdraws the notifications, and remembers the latest one
/// requested for each chat. A notification waiting for its avatar is only
/// sent if no newer one (or a withdrawal) came in the meantime.
///
/// A notification is sent once: GNOME Shell shows a banner again, with its
/// sound, every time a notification is replaced, so sending it first without
/// the avatar and again with it popped up every message twice.
pub(crate) struct Notifier {
    send: Box<SendNotification>,
    withdraw: Box<dyn Fn(&str)>,
    latest: RefCell<HashMap<String, Rc<ChatNotification>>>,
}

impl std::fmt::Debug for Notifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notifier")
            .field("latest", &self.latest.borrow().keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Notifier {
    pub(crate) fn new(
        send: impl Fn(&str, &ChatNotification) + 'static,
        withdraw: impl Fn(&str) + 'static,
    ) -> Self {
        Self {
            send: Box::new(send),
            withdraw: Box::new(withdraw),
            latest: Default::default(),
        }
    }

    /// Makes the notification the latest one of the id, to be sent with
    /// `send_if_latest`.
    fn request(&self, id: &str, notification: &Rc<ChatNotification>) {
        self.latest
            .borrow_mut()
            .insert(id.to_owned(), notification.clone());
    }

    /// Sends the notification if it is still the latest one of the id.
    fn send_if_latest(&self, id: &str, notification: &Rc<ChatNotification>) {
        let is_latest = self
            .latest
            .borrow()
            .get(id)
            .is_some_and(|latest| Rc::ptr_eq(latest, notification));
        if is_latest {
            (self.send)(id, notification);
        } else {
            log::debug!("Notification {id}: superseded, not sending");
        }
    }

    fn show(&self, id: &str, notification: &Rc<ChatNotification>) {
        self.request(id, notification);
        (self.send)(id, notification);
    }

    fn withdraw(&self, id: &str) {
        self.latest.borrow_mut().remove(id);
        (self.withdraw)(id);
    }
}

/// How long a notification waits for the avatar of its chat to be downloaded
/// and decoded before it is sent without it.
const AVATAR_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// The most characters of a paragraph shown in a notification.
const NOTIFICATION_EXCERPT_MAX_CHARS: usize = 200;

/// The first paragraph of a message, cut at a word boundary when it is longer
/// than `NOTIFICATION_EXCERPT_MAX_CHARS`, followed by "…" when anything was
/// left out. Long posts, e.g. of channels, otherwise fill the whole
/// notification.
fn notification_excerpt(text: &str) -> String {
    let text = text.trim();
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let Some(paragraph) = lines.next() else {
        return String::new();
    };
    let mut truncated = lines.next().is_some();

    let mut excerpt = paragraph.to_owned();
    if let Some((cut, _)) = paragraph.char_indices().nth(NOTIFICATION_EXCERPT_MAX_CHARS) {
        // Cut at the last space before the limit, unless it is a single word.
        let head = &paragraph[..cut];
        let end = head.rfind(char::is_whitespace).unwrap_or(cut);
        excerpt = head[..end].trim_end().to_owned();
        truncated = true;
    }

    if truncated {
        excerpt.push('…');
    }
    excerpt
}

/// The title and the body of a notification, `None` for the types that are
/// not shown.
fn notification_text(
    chat: &model::Chat,
    notification_type: tdlib::enums::NotificationType,
) -> Option<(String, String)> {
    match notification_type {
        tdlib::enums::NotificationType::NewMessage(data) => {
            let message = model::Message::new(chat, data.message);
            let mut body = notification_excerpt(&strings::message_content(&message));

            // Add the sender's name to the body if the chat is a group
            if matches!(chat.chat_type(), model::ChatType::BasicGroup(_))
                || matches!(chat.chat_type(), model::ChatType::Supergroup(s) if !s.is_channel())
            {
                let sender_name = strings::message_sender(&message.sender(), true);
                body.insert_str(0, &(sender_name + ": "));
            }

            Some((chat.title(), body))
        }
        tdlib::enums::NotificationType::NewCall(_) => {
            Some((chat.title(), gettext("Incoming call")))
        }
        other => {
            log::debug!("Notification: ignoring type {other:?}");
            None
        }
    }
}

/// Shows the latest notification of a group as the single notification of its
/// chat, also when the avatar of the chat is not downloaded yet (it is added
/// when it is), and withdraws it when the group gets empty (the chat was read).
fn handle_notification_group(
    notification_group: tdlib::types::UpdateNotificationGroup,
    session: &model::ClientStateSession,
    notifier: &Rc<Notifier>,
) {
    log::debug!(
        "Handling notification group update: {} added, {} removed, {} total",
        notification_group.added_notifications.len(),
        notification_group.removed_notification_ids.len(),
        notification_group.total_count
    );

    // Notifications sent by older versions, one per message.
    for notification_id in &notification_group.removed_notification_ids {
        (notifier.withdraw)(&notification_id.to_string());
    }

    // The update of a notification group follows the `updateNewChat` of its
    // chat, so this only misses if that update was lost.
    let Some(chat) = session.try_chat(notification_group.chat_id) else {
        log::warn!(
            "Ignoring the notification group {} of the unknown chat {}",
            notification_group.notification_group_id,
            notification_group.chat_id
        );
        return;
    };

    let client_id = session.client_().id();
    let id = chat_notification_id(client_id, chat.id());

    if notification_group.total_count == 0 {
        log::debug!("Notification {id}: withdrawing");
        notifier.withdraw(&id);
        return;
    }

    // Only removals: the shown notification stays until the group is empty.
    let Some(latest) = notification_group.added_notifications.into_iter().last() else {
        return;
    };
    let message_id = match &latest.r#type {
        tdlib::enums::NotificationType::NewMessage(data) => Some(data.message.id),
        _ => None,
    };
    let Some((title, body)) = notification_text(&chat, latest.r#type) else {
        return;
    };
    let title = if notification_group.total_count > 1 {
        format!("{title} ({})", notification_group.total_count)
    } else {
        title
    };

    let notification = Rc::new(ChatNotification {
        title,
        body,
        client_id,
        chat_id: chat.id(),
        message_id,
        icon: Default::default(),
        #[cfg(target_os = "android")]
        silent: latest.is_silent || notification_group.notification_sound_id == 0,
        #[cfg(target_os = "android")]
        account: session.client_().database_info().0.directory_base_name,
    });

    let Some(avatar) = chat.avatar() else {
        log::debug!("Notification {id}: sending without icon");
        notifier.show(&id, &notification);
        return;
    };

    let avatar_file = avatar.0;
    let is_downloaded = avatar_file.local.is_downloading_completed;
    if is_downloaded {
        if let Some(texture) = texture_loader::cached(&avatar_file.local.path) {
            notification.icon.replace(Some(texture));
            log::debug!("Notification {id}: sending with cached avatar");
            notifier.show(&id, &notification);
            return;
        }
    }

    // The avatar is downloaded or decoded off the main thread, and the
    // notification is sent once with it, or without it if that takes too long.
    log::debug!("Notification {id}: loading avatar {}", avatar_file.id);
    notifier.request(&id, &notification);

    let notifier = notifier.clone();
    let session = session.clone();
    utils::spawn(async move {
        let avatar = async {
            let path = if is_downloaded {
                avatar_file.local.path
            } else {
                session
                    .download_file(avatar_file.id)
                    .await
                    .map_err(|e| format!("Failed to download an avatar: {e:?}"))?
                    .local
                    .path
            };
            texture_loader::load(&path)
                .await
                .map_err(|e| format!("Failed to load an avatar: {e}"))
        };
        match glib::future_with_timeout(AVATAR_WAIT, avatar).await {
            Ok(Ok(texture)) => {
                notification.icon.replace(Some(texture));
            }
            Ok(Err(e)) => log::warn!("{e}"),
            Err(_) => log::debug!("Notification {id}: avatar not ready, sending without it"),
        }
        notifier.send_if_latest(&id, &notification);
    });
}

/// Checks of the notifications (5418fc72) that need GTK, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_check() {
    use crate::model::test_support::*;

    eprintln!("notifications: one per chat, sent at once");

    isolated(|| {
        let session = session();
        add_user(&session, 42);
        let alice = add_private_chat(&session, 42, 42, "Alice");
        add_user(&session, 43);
        let bob = add_private_chat(&session, 43, 43, "Bob");
        // Bob's photo is not downloaded yet
        session.handle_update(tdlib::enums::Update::ChatPhoto(
            tdlib::types::UpdateChatPhoto {
                chat_id: bob.id(),
                photo: Some(tdlib::types::ChatPhotoInfo {
                    small: file(500),
                    big: file(501),
                    minithumbnail: None,
                    has_animation: false,
                    is_personal: false,
                }),
            },
        ));
        assert!(alice.avatar().is_none());
        assert!(bob.avatar().is_some());

        let new_message = |chat: &model::Chat, id: i32, body: &str| tdlib::types::Notification {
            id,
            date: DAY,
            is_silent: false,
            r#type: tdlib::enums::NotificationType::NewMessage(
                tdlib::types::NotificationTypeNewMessage {
                    message: message(chat.id(), id as i64, DAY, 0, text(body)),
                    show_preview: true,
                },
            ),
        };
        let group = |chat: &model::Chat, total_count, added, removed| {
            tdlib::types::UpdateNotificationGroup {
                notification_group_id: 1,
                r#type: tdlib::enums::NotificationGroupType::Messages,
                chat_id: chat.id(),
                notification_settings_chat_id: chat.id(),
                notification_sound_id: 0,
                total_count,
                added_notifications: added,
                removed_notification_ids: removed,
            }
        };

        assert_eq!(
            notification_text(&alice, new_message(&alice, 1, "hi").r#type),
            Some(("Alice".to_owned(), "hi".to_owned()))
        );

        // Long posts are cut to their first paragraph.
        assert_eq!(notification_excerpt("hi"), "hi");
        assert_eq!(
            notification_excerpt("\n first \n\n second\nthird"),
            "first…"
        );
        let long = "word ".repeat(137);
        let excerpt = notification_excerpt(&long);
        assert!(excerpt.ends_with("word…"), "{excerpt}");
        assert!(excerpt.chars().count() <= NOTIFICATION_EXCERPT_MAX_CHARS + 1);
        assert_eq!(
            notification_excerpt(&"x".repeat(300)).chars().count(),
            NOTIFICATION_EXCERPT_MAX_CHARS + 1
        );
        assert_eq!(
            notification_text(
                &alice,
                new_message(&alice, 1, "Title\n\nA long post").r#type
            ),
            Some(("Alice".to_owned(), "Title…".to_owned()))
        );
        assert_eq!(
            notification_text(
                &alice,
                tdlib::enums::NotificationType::NewCall(tdlib::types::NotificationTypeNewCall {
                    call_id: 7
                })
            ),
            Some(("Alice".to_owned(), gettext("Incoming call")))
        );

        let sent = Rc::new(RefCell::new(Vec::<String>::new()));
        let withdrawn = Rc::new(RefCell::new(Vec::<String>::new()));
        let notifier = Rc::new(Notifier::new(
            clone!(
                #[strong]
                sent,
                move |id, _| sent.borrow_mut().push(id.to_owned())
            ),
            clone!(
                #[strong]
                withdrawn,
                move |id| withdrawn.borrow_mut().push(id.to_owned())
            ),
        ));

        let client_id = session.client_().id();
        let alice_id = chat_notification_id(client_id, alice.id());
        let bob_id = chat_notification_id(client_id, bob.id());

        // Runs the main loop until `count` notifications were sent, or the
        // avatar wait is well over.
        let wait_sent = |count: usize| {
            // `isolated` runs the test on its own thread-default context.
            let ctx = glib::MainContext::ref_thread_default();
            let deadline = std::time::Instant::now() + AVATAR_WAIT * 3;
            while sent.borrow().len() < count && std::time::Instant::now() < deadline {
                ctx.iteration(false);
            }
        };

        // A chat without a photo is sent right away. A second message of a
        // chat replaces its notification.
        handle_notification_group(
            group(&alice, 1, vec![new_message(&alice, 1, "hi")], vec![]),
            &session,
            &notifier,
        );
        handle_notification_group(
            group(
                &alice,
                2,
                vec![new_message(&alice, 2, "a"), new_message(&alice, 3, "b")],
                vec![],
            ),
            &session,
            &notifier,
        );
        assert_eq!(*sent.borrow(), [alice_id.clone(), alice_id.clone()]);

        // A chat whose photo is still to be downloaded is sent once, when the
        // avatar is loaded or the wait for it is over, not once without the
        // avatar and again with it (which shows the banner twice).
        handle_notification_group(
            group(&bob, 1, vec![new_message(&bob, 4, "yo")], vec![137]),
            &session,
            &notifier,
        );
        assert_eq!(*withdrawn.borrow(), ["137"]);
        wait_sent(3);
        assert_eq!(
            *sent.borrow(),
            [alice_id.clone(), alice_id.clone(), bob_id.clone()]
        );

        // Only the newest of the notifications waiting for an avatar is sent.
        handle_notification_group(
            group(&bob, 2, vec![new_message(&bob, 5, "one")], vec![]),
            &session,
            &notifier,
        );
        handle_notification_group(
            group(&bob, 3, vec![new_message(&bob, 6, "two")], vec![]),
            &session,
            &notifier,
        );
        wait_sent(5);
        assert_eq!(sent.borrow().len(), 4);

        // A withdrawal cancels a notification still waiting for its avatar.
        handle_notification_group(
            group(&bob, 4, vec![new_message(&bob, 7, "three")], vec![]),
            &session,
            &notifier,
        );
        handle_notification_group(group(&bob, 0, vec![], vec![]), &session, &notifier);
        wait_sent(5);
        assert_eq!(sent.borrow().len(), 4);

        // Only removals keep the notification, an empty group withdraws it.
        handle_notification_group(group(&alice, 1, vec![], vec![2]), &session, &notifier);
        assert_eq!(*withdrawn.borrow(), ["137", bob_id.as_str(), "2"]);
        handle_notification_group(group(&alice, 0, vec![], vec![3]), &session, &notifier);
        assert_eq!(
            *withdrawn.borrow(),
            ["137", bob_id.as_str(), "2", "3", alice_id.as_str()]
        );
        assert_eq!(sent.borrow().len(), 4);
    });
}
