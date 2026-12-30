mod album_layout;
mod base;
mod bubble;
mod document;
mod edit_history;
mod file_status;
mod gift;
mod indicators;
mod label;
mod location;
mod media_album;
mod media_album_grid;
mod media_album_layout;
mod media_download_button;
mod media_loader;
mod media_photo_tile;
mod media_picture;
mod media_thumbnail;
mod media_video_tile;
mod message_link;
mod photo;
mod poll;
mod quick_reactions;
mod quote;
mod reaction_icon;
mod reactions;
mod reactions_chooser;
mod reply;
mod rich_table;
mod sticker;
mod text;
mod venue;
mod video;
mod voice;

use std::cell::Cell;
use std::cell::RefCell;
use std::sync::OnceLock;

use adw::prelude::*;
use gettextrs::gettext;
use glib::clone;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::subclass::prelude::*;
use gtk::CompositeTemplate;

pub(crate) use self::base::MessageBase;
pub(crate) use self::base::MessageBaseExt;
pub(crate) use self::base::MessageBaseImpl;
pub(crate) use self::bubble::MessageBubble;
pub(crate) use self::document::MessageDocument;
pub(crate) use self::document::StatusIndicator as MessageDocumentStatusIndicator;
pub(crate) use self::file_status::FileStatus;
pub(crate) use self::gift::MessageGift;
pub(crate) use self::indicators::MessageIndicators;
pub(crate) use self::label::MessageLabel;
pub(crate) use self::location::MessageLocation;
pub(crate) use self::media_album::MessageMediaAlbum;
pub(crate) use self::media_album_grid::MediaAlbumGrid;
pub(crate) use self::media_download_button::MediaDownloadButton;
pub(crate) use self::media_loader::MediaLoader;
pub(crate) use self::media_photo_tile::MediaPhotoTile;
pub(crate) use self::media_picture::MediaPicture;
pub(crate) use self::media_thumbnail::MediaThumbnail;
pub(crate) use self::media_video_tile::MediaVideoTile;
use self::message_link::LinkKind;
pub(crate) use self::photo::MessagePhoto;
pub(crate) use self::poll::MessagePoll;
pub(crate) use self::quick_reactions::QuickReactions;
pub(crate) use self::reaction_icon::custom_emoji;
pub(crate) use self::reactions::MessageReactions;
pub(crate) use self::reactions_chooser::ReactionsChooser;
pub(crate) use self::reply::MessageReply;
use self::rich_table::RichTable;
pub(crate) use self::sticker::MessageSticker;
pub(crate) use self::text::MessageText;
pub(crate) use self::venue::MessageVenue;
pub(crate) use self::video::MessageVideo;
pub(crate) use self::voice::MessageVoiceNote;
use super::bot_keyboard::InlineKeyboard;
use crate::model;
use crate::types::MessageId;
use crate::ui;
use crate::utils;

const AVATAR_SIZE: i32 = 32;
const SPACING: i32 = 6;

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/session/content/message_row/mod.ui")]
    pub(crate) struct Row {
        /// A `model::Message` or `SponsoredMessage`
        pub(super) message: RefCell<Option<glib::Object>>,
        pub(super) content: RefCell<Option<gtk::Widget>>,
        /// Holds the content and the inline keyboard below it.
        pub(super) column: gtk::Box,
        pub(super) inline_keyboard: InlineKeyboard,
        pub(super) avatar: RefCell<Option<ui::Avatar>>,
        /// The signal handler ids of the `can_be_*` properties of the current
        /// message, which are used to update the actions when the properties
        /// are fetched lazily.
        pub(super) properties_handler_ids: RefCell<Vec<glib::SignalHandlerId>>,
        /// The signal handler id of the `available-reactions` property of the
        /// current message's chat, which is used to update the actions when
        /// the chat's reaction settings change.
        pub(super) chat_properties_handler_id: RefCell<Option<glib::SignalHandlerId>>,
        /// The round check mark of the selection mode, the first child.
        pub(super) check: gtk::Image,
        pub(super) check_added: Cell<bool>,
        pub(super) selection_active: Cell<bool>,
        pub(super) selected: Cell<bool>,
        /// Whether the text of the message is selectable (it is the only
        /// selected message).
        pub(super) text_selectable: Cell<bool>,
        /// The message whose file "Save" stores: the one of the tile the
        /// menu was opened on in a media album, else the message of the row.
        pub(super) save_target: RefCell<Option<model::Message>>,
        /// The kind and the text of the link the menu was opened on.
        pub(super) menu_link: RefCell<Option<(LinkKind, String)>>,
        /// The message and the part of its text that was selected when the
        /// menu was opened, for "Reply with Quote".
        pub(super) menu_quote: RefCell<Option<(MessageId, tdlib::types::InputTextQuote)>>,
        /// Whether the current press may toggle the selection on release.
        pub(super) selection_armed: Cell<bool>,
        /// How often the selection click claimed its sequence.
        #[cfg(test)]
        pub(super) claims: Cell<u32>,
        #[template_child]
        pub(super) selection_click: TemplateChild<gtk::GestureClick>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Row {
        const NAME: &'static str = "PaplMessageRow";
        type Type = super::Row;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_instance_callbacks();

            klass.install_action("message-row.reply", None, move |widget, _, _| {
                widget.reply()
            });
            klass.install_action("message-row.reply-quote", None, move |widget, _, _| {
                widget.reply_with_quote()
            });
            klass.install_action("message-row.edit", None, move |widget, _, _| widget.edit());
            klass.install_action("message-row.revoke-delete", None, move |widget, _, _| {
                widget.show_delete_dialog(true)
            });
            klass.install_action("message-row.delete", None, move |widget, _, _| {
                widget.show_delete_dialog(false)
            });
            klass.install_action("message-row.react-menu", None, move |widget, _, _| {
                widget.show_reactions_chooser()
            });
            klass.install_action("message-row.copy-text", None, move |widget, _, _| {
                widget.copy_text()
            });
            for kind in LinkKind::ALL {
                klass.install_action(kind.action(), None, move |widget, _, _| widget.copy_link());
            }
            klass.install_action("message-row.select", None, move |widget, _, _| {
                widget.select()
            });
            klass.install_action("message-row.forward", None, move |widget, _, _| {
                widget.forward()
            });
            klass.install_action(
                "message-row.save-to-saved-messages",
                None,
                move |widget, _, _| widget.save_to_saved_messages(),
            );
            klass.install_action(
                "message-row.show-edit-history",
                None,
                move |widget, _, _| widget.show_edit_history(),
            );
            klass.install_action("message-row.forget-deleted", None, move |widget, _, _| {
                widget.forget_deleted()
            });
            klass.install_action("message-row.save", None, move |widget, _, _| {
                widget.save_file()
            });
            klass.install_action("message-row.retract-vote", None, move |widget, _, _| {
                widget.retract_vote()
            });
            klass.install_action("message-row.stop-poll", None, move |widget, _, _| {
                widget.show_stop_poll_dialog()
            });
            klass.install_action("message-row.pin", None, move |widget, _, _| {
                widget.toggle_pinned(true)
            });
            klass.install_action("message-row.unpin", None, move |widget, _, _| {
                widget.toggle_pinned(false)
            });
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for Row {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                vec![glib::ParamSpecObject::builder::<glib::Object>("message")
                    .explicit_notify()
                    .build()]
            })
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            let obj = self.obj();

            match pspec.name() {
                "message" => obj.set_message(value.get().unwrap()),
                _ => unimplemented!(),
            }
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            let obj = self.obj();

            match pspec.name() {
                "message" => obj.message().to_value(),
                _ => unimplemented!(),
            }
        }

        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.add_css_class("message-row");
            obj.ensure_check();

            self.column.set_orientation(gtk::Orientation::Vertical);
            self.column.set_spacing(SPACING);
            self.column.set_hexpand(true);
            self.column.set_valign(gtk::Align::Start);
            self.column.append(&self.inline_keyboard);
            self.column.insert_before(&*obj, gtk::Widget::NONE);
        }

        fn dispose(&self) {
            self.check.unparent();

            if let Some(avatar) = self.avatar.borrow().as_ref() {
                avatar.unparent();
            }

            if let Some(content) = self.content.borrow().as_ref() {
                content.unparent();
            }

            self.column.unparent();
        }
    }

    impl WidgetImpl for Row {}
}

glib::wrapper! {
    pub(crate) struct Row(ObjectSubclass<imp::Row>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

#[gtk::template_callbacks]
impl Row {
    pub(crate) fn new(message: &glib::Object) -> Self {
        let layout_manager = gtk::BoxLayout::builder().spacing(SPACING).build();
        glib::Object::builder()
            .property("layout-manager", layout_manager)
            .property("message", message)
            .build()
    }

    #[template_callback]
    fn on_released(&self, n_press: i32, _x: f64, _y: f64) {
        if n_press == 2 && self.can_reply_to_message() {
            self.reply();
        }
    }

    /// Whether a click selects the message instead of using what is below it:
    /// always in the selection mode, with Ctrl otherwise.
    fn selection_click_wanted_now(&self, ctrl: bool) -> bool {
        // Sponsored and deleted messages can't be selected.
        self.message()
            .downcast_ref::<model::Message>()
            .is_some_and(|message| !message.is_deleted())
            && selection_click_wanted(self.imp().selection_active.get(), ctrl)
    }

    #[template_callback]
    fn on_selection_pressed(&self, n_press: i32, x: f64, y: f64) {
        let imp = self.imp();
        imp.selection_armed.set(false);

        // Taps, double taps and drags on the selectable text belong to its
        // text view (words, handles). A tap elsewhere in the row still toggles.
        let picked = self.pick(x, y, gtk::PickFlags::DEFAULT);
        if picked.is_some_and(|picked| {
            self.active_text_views()
                .iter()
                .any(|view| picked == *view || picked.is_ancestor(view))
        }) {
            return;
        }

        let ctrl = imp
            .selection_click
            .current_event_state()
            .contains(gdk::ModifierType::CONTROL_MASK);
        if !self.selection_click_wanted_now(ctrl) {
            return;
        }

        // A mouse has no scroll gesture to protect, so claiming at once also
        // cancels the links and media below. A touch is claimed on release
        // instead: a drag that scrolls the history is then claimed by the
        // scrolled window first and never toggles the row.
        let is_touch = imp
            .selection_click
            .current_event_device()
            .is_some_and(|device| device.source() == gdk::InputSource::Touchscreen);

        // The second press of a double click with a mouse must not undo the
        // first, but it is still claimed so that it does not reply to the
        // message. GTK counts quick taps as multi-presses wherever they land,
        // and every tap is a toggle for the user (undoing a wrong tap), so a
        // touch is always armed.
        imp.selection_armed
            .set(press_arms_toggle(is_touch, n_press));

        if !is_touch {
            self.claim_selection_click();
        }
    }

    #[template_callback]
    fn on_selection_released(&self, _n_press: i32, _x: f64, _y: f64) {
        let imp = self.imp();
        if !imp.selection_armed.replace(false) {
            return;
        }

        // Cancels the link and media gestures below before they handle the
        // release.
        self.claim_selection_click();
        self.select();
    }

    fn claim_selection_click(&self) {
        let imp = self.imp();
        imp.selection_click
            .set_state(gtk::EventSequenceState::Claimed);
        // An emitted signal has no event sequence to claim, so tests count.
        #[cfg(test)]
        imp.claims.set(imp.claims.get() + 1);
    }

    #[template_callback]
    fn on_selection_cancelled(&self) {
        self.imp().selection_armed.set(false);
    }

    fn select(&self) {
        if let Ok(message) = self.message().downcast::<model::Message>() {
            self.activate_action(
                "chat-history.toggle-selection",
                Some(&message.id().to_variant()),
            )
            .unwrap();
        }
    }

    /// Asks for the chat to forward the message to.
    fn forward(&self) {
        if let Ok(message) = self.message().downcast::<model::Message>() {
            // No chat history above the row: nothing to do
            let _ = self.activate_action(
                "chat-history.forward-message",
                Some(&message.id().to_variant()),
            );
        }
    }

    /// Forwards the message to the Saved Messages.
    fn save_to_saved_messages(&self) {
        if let Ok(message) = self.message().downcast::<model::Message>() {
            // No chat history above the row: nothing to do
            let _ = self.activate_action(
                "chat-history.save-message",
                Some(&message.id().to_variant()),
            );
        }
    }

    /// Makes a click or a tap on the avatar open the profile of the user, bot
    /// or chat it shows. In the selection mode (or with Ctrl) the selection
    /// click claims the press first, in the capture phase, so it selects.
    fn setup_avatar_click(&self, avatar: &ui::Avatar) {
        let click = gtk::GestureClick::builder().button(1).build();
        click.connect_released(clone!(
            #[weak(rename_to = obj)]
            self,
            #[weak]
            avatar,
            move |click, n_press, _, _| {
                let Some(item) = avatar.item() else {
                    return;
                };
                // Also keeps a double click from replying to the message.
                click.set_state(gtk::EventSequenceState::Claimed);
                if n_press == 1 {
                    obj.open_profile_of(item);
                }
            }
        ));
        avatar.add_controller(click);
    }

    /// Opens the profile of `item`, a user (in their private chat) or a chat.
    fn open_profile_of(&self, item: glib::Object) {
        let Some(history) = self
            .ancestor(ui::ChatHistory::static_type())
            .and_downcast::<ui::ChatHistory>()
        else {
            return;
        };

        if let Some(chat) = item.downcast_ref::<model::Chat>() {
            history.open_profile(chat);
        } else if let Ok(user) = item.downcast::<model::User>() {
            utils::spawn(async move {
                let session = user.session_();
                match tdlib::functions::create_private_chat(
                    user.id(),
                    false,
                    session.client_().id(),
                )
                .await
                {
                    Ok(tdlib::enums::Chat::Chat(data)) => match session.try_chat(data.id) {
                        Some(chat) => history.open_profile(&chat),
                        None => log::warn!("The private chat {} is not known", data.id),
                    },
                    Err(e) => {
                        log::warn!("Error opening the profile of user {}: {e:?}", user.id())
                    }
                }
            });
        }
    }

    /// Creates the check mark and puts it first, before the avatar and the
    /// content.
    fn ensure_check(&self) {
        let imp = self.imp();
        if imp.check_added.replace(true) {
            return;
        }
        let check = &imp.check;

        check.set_icon_name(Some("object-select-symbolic"));
        check.add_css_class("selection-check");
        check.set_valign(gtk::Align::Center);
        check.set_can_target(false);
        check.set_visible(false);
        check.insert_after(self, gtk::Widget::NONE);
    }

    /// The text views of the message while its text is selectable: one, or
    /// one for each text and cell of a message with tables.
    pub(crate) fn active_text_views(&self) -> Vec<gtk::TextView> {
        self.message_labels()
            .iter()
            .filter_map(ui::MessageLabel::text_view)
            .collect()
    }

    /// The first of the text views, see `active_text_views`.
    #[cfg(test)]
    pub(crate) fn active_text_view(&self) -> Option<gtk::TextView> {
        self.active_text_views().into_iter().next()
    }

    fn message_labels(&self) -> Vec<ui::MessageLabel> {
        self.imp()
            .content
            .borrow()
            .as_ref()
            .map(find_message_labels)
            .unwrap_or_default()
    }

    fn apply_text_selectable(&self) {
        for label in self.message_labels() {
            label.set_text_selectable(self.imp().text_selectable.get());
        }
    }

    pub(crate) fn selection_active(&self) -> bool {
        self.imp().selection_active.get()
    }

    pub(crate) fn is_selected(&self) -> bool {
        self.imp().selected.get()
    }

    /// Shows or hides the check mark and highlights the row if selected. The
    /// text of the message is selectable if `text_selectable`.
    pub(crate) fn set_selection_state(&self, active: bool, selected: bool, text_selectable: bool) {
        let imp = self.imp();
        imp.selection_active.set(active);
        imp.selected.set(selected);
        imp.text_selectable
            .set(active && selected && text_selectable);
        self.apply_text_selectable();
        // A link in a label claims the touch before the row sees it, so while
        // selecting, the label is out of the way and a tap reaches the row.
        for label in self.message_labels() {
            label.set_selecting(active);
        }
        // The menu of an already selected message has no Select item, which
        // would deselect it.
        self.update_actions();

        imp.check.set_visible(active);
        for widget in [imp.check.upcast_ref::<gtk::Widget>(), self.upcast_ref()] {
            let class = if widget == self.upcast_ref::<gtk::Widget>() {
                "selected-message"
            } else {
                "selected"
            };
            if active && selected {
                widget.add_css_class(class);
            } else {
                widget.remove_css_class(class);
            }
        }
    }

    /// Tints the row for a moment, for the message that was jumped to, see
    /// `ChatHistory::highlighted_message_id`.
    pub(crate) fn set_highlighted(&self, highlighted: bool) {
        if highlighted {
            self.add_css_class("highlighted-message");
        } else {
            self.remove_css_class("highlighted-message");
        }
    }

    fn reply(&self) {
        if let Ok(message) = self.message().downcast::<model::Message>() {
            self.activate_action("chat-history.reply", Some(&message.id().to_variant()))
                .unwrap();
        }
    }

    /// Replies with the quote of the text that was selected when the menu was
    /// opened.
    fn reply_with_quote(&self) {
        let Some((message_id, quote)) = self.imp().menu_quote.borrow().clone() else {
            return;
        };
        if quote::is_too_long(&quote) {
            utils::show_toast(self, gettext("The selected text is too long to quote"));
            return;
        }
        if let Some(history) = self
            .ancestor(ui::ChatHistory::static_type())
            .and_downcast::<ui::ChatHistory>()
        {
            history.reply_with_quote(message_id, quote);
        }
    }

    /// The quote of the selected text of the message, and the message that has
    /// the text.
    fn selected_quote(&self) -> Option<(MessageId, tdlib::types::InputTextQuote)> {
        let message = self.message().downcast::<model::Message>().ok()?;
        // Secret chats have no quotes.
        if !self.can_reply_to_message()
            || matches!(message.chat_().chat_type(), model::ChatType::Secret(_))
        {
            return None;
        }

        let (shown, start, end) = self
            .message_labels()
            .iter()
            .find_map(ui::MessageLabel::selected_range)?;
        let (message_id, text) = quote::quotable_text(&message)?;
        // The offsets are those of the text only if the label begins with it.
        if !shown.starts_with(&text.text) {
            return None;
        }
        Some((message_id, quote::quote(&text, start, end)?))
    }

    /// Selects the characters `start..end` of the text of the message, for the
    /// automation.
    pub(crate) fn select_text(&self, start: i32, end: i32) {
        if let Some(label) = self.message_labels().first() {
            label.select_range(start, end);
        }
    }

    fn edit(&self) {
        if let Ok(message) = self.message().downcast::<model::Message>() {
            self.activate_action("chat-history.edit", Some(&message.id().to_variant()))
                .unwrap();
        }
    }

    fn show_reactions_chooser(&self) {
        let Ok(message) = self.message().downcast::<model::Message>() else {
            return;
        };

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let reactions = match message.available_reactions().await {
                    Ok(reactions) => reactions,
                    Err(e) => {
                        log::debug!("Error getting available message reactions: {e:?}");
                        return;
                    }
                };

                if reactions.is_empty() {
                    return;
                }

                let chooser = ui::ReactionsChooser::new(&message);
                chooser.set_reactions(reactions);
                chooser.set_parent(&obj);
                chooser.connect_closed(|chooser| chooser.unparent());
                chooser.popup();
            }
        ));
    }

    /// Shows the versions of the edited message kept by the message archive.
    fn show_edit_history(&self) {
        let Ok(message) = self.message().downcast::<model::Message>() else {
            return;
        };

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let versions = message.versions().await;
                edit_history::dialog(&versions).present(Some(&obj));
            }
        ));
    }

    /// Asks whether to pin or unpin the message, and does it.
    fn toggle_pinned(&self, pin: bool) {
        let Ok(message) = self.message().downcast::<model::Message>() else {
            return;
        };
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                if pin {
                    super::pinned::pin(&obj, &message).await;
                } else {
                    super::pinned::unpin(&obj, &message).await;
                }
            }
        ));
    }

    /// Removes the deleted message from the message archive, and so from the
    /// chat history.
    fn forget_deleted(&self) {
        if let Ok(message) = self.message().downcast::<model::Message>() {
            if message.is_deleted() {
                message.chat_().forget_deleted_messages(vec![message.id()]);
            }
        }
    }

    fn show_delete_dialog(&self, revoke: bool) {
        let window: gtk::Window = self.root().and_then(|root| root.downcast().ok()).unwrap();

        let message = if revoke {
            gettext("Do you want to delete this message for <b>everyone</b>?")
        } else {
            gettext("Do you want to delete this message?")
        };

        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Confirm Message Deletion"))
            .body_use_markup(true)
            .body(message)
            .build();

        dialog.add_responses(&[("no", &gettext("_No")), ("yes", &gettext("_Yes"))]);
        dialog.set_default_response(Some("no"));
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Destructive);

        dialog.choose(
            Some(&window),
            gio::Cancellable::NONE,
            clone!(
                #[weak(rename_to = obj)]
                self,
                move |response| {
                    if response == "yes" {
                        if let Ok(message) = obj.message().downcast::<model::Message>() {
                            utils::spawn(async move {
                                if let Err(e) = message.delete(revoke).await {
                                    log::warn!(
                                        "Error deleting a message (revoke = {}): {:?}",
                                        revoke,
                                        e
                                    );
                                }
                            });
                        }
                    }
                }
            ),
        );
    }

    fn retract_vote(&self) {
        let Ok(message) = self.message().downcast::<model::Message>() else {
            return;
        };
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                if let Err(e) = message.set_poll_answer(Vec::new()).await {
                    log::warn!("Error retracting a vote: {e:?}");
                    utils::show_toast(&obj, e.message);
                }
            }
        ));
    }

    fn show_stop_poll_dialog(&self) {
        let Some(window) = self.root().and_downcast::<gtk::Window>() else {
            return;
        };

        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Stop Poll?"))
            .body(gettext(
                "The results become final and nobody can vote anymore. This cannot be undone.",
            ))
            .build();
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("stop", &gettext("_Stop Poll")),
        ]);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("stop", adw::ResponseAppearance::Destructive);

        dialog.choose(
            Some(&window),
            gio::Cancellable::NONE,
            clone!(
                #[weak(rename_to = obj)]
                self,
                move |response| {
                    if response != "stop" {
                        return;
                    }
                    let Ok(message) = obj.message().downcast::<model::Message>() else {
                        return;
                    };
                    utils::spawn(async move {
                        if let Err(e) = message.stop_poll().await {
                            log::warn!("Error stopping a poll: {e:?}");
                            utils::show_toast(&obj, e.message);
                        }
                    });
                }
            ),
        );
    }

    pub(crate) fn message(&self) -> glib::Object {
        self.imp().message.borrow().clone().unwrap()
    }

    pub(crate) fn set_message(&self, message: glib::Object) {
        let imp = self.imp();

        if imp.message.borrow().as_ref() == Some(&message) {
            // The message is unchanged, but the way it is displayed may have
            // changed, e.g. when it became the representative of a media
            // album with a second member.
            self.update_content(message);
            return;
        }

        if let Some(message) = message.downcast_ref::<model::Message>() {
            let show_avatar = if message.is_outgoing() {
                false
            } else if message.chat_().is_own_chat() || message.chat_().is_replies_chat() {
                message.forward_info().is_some()
            } else {
                match message.chat_().chat_type() {
                    model::ChatType::BasicGroup(_) => true,
                    model::ChatType::Supergroup(supergroup) => !supergroup.is_channel(),
                    _ => false,
                }
            };

            if show_avatar {
                let avatar = {
                    let mut avatar_borrow = imp.avatar.borrow_mut();
                    if let Some(avatar) = avatar_borrow.clone() {
                        avatar
                    } else {
                        let avatar = ui::Avatar::new();
                        avatar.set_size(AVATAR_SIZE);
                        avatar.set_valign(gtk::Align::End);
                        self.setup_avatar_click(&avatar);

                        // Insert after the check mark, at the beginning
                        self.ensure_check();
                        avatar.insert_after(self, Some(&imp.check));

                        *avatar_borrow = Some(avatar.clone());
                        avatar
                    }
                };

                if message.chat_().is_own_chat() || message.chat_().is_replies_chat() {
                    match message.forward_info().unwrap().origin() {
                        model::MessageForwardOrigin::User(user) => {
                            avatar.set_custom_text(None);
                            avatar.set_item(Some(user.upcast()));
                        }
                        model::MessageForwardOrigin::Chat { chat, .. }
                        | model::MessageForwardOrigin::Channel { chat, .. } => {
                            avatar.set_custom_text(None);
                            avatar.set_item(Some(chat.upcast()));
                        }
                        model::MessageForwardOrigin::HiddenUser { sender_name } => {
                            avatar.set_item(None);
                            avatar.set_custom_text(Some(&sender_name));
                        }
                    }
                } else {
                    let avatar_item = match message.sender() {
                        model::MessageSender::User(user) => user.upcast(),
                        model::MessageSender::Chat(chat) => chat.upcast(),
                    };
                    avatar.set_custom_text(None);
                    avatar.set_item(Some(avatar_item));
                }

                // A hidden sender of a forward has no profile to open.
                avatar.set_cursor_from_name(avatar.item().is_some().then_some("pointer"));
            } else {
                if let Some(avatar) = imp.avatar.borrow().as_ref() {
                    avatar.unparent();
                }
                imp.avatar.replace(None);
            }
        }

        self.update_content(message.clone());

        // Disconnect the properties handlers of the previous message
        let previous = imp.message.replace(Some(message));
        if let Some(previous) = previous {
            if let Some(handler_id) = imp.chat_properties_handler_id.take() {
                if let Some(previous_message) = previous.downcast_ref::<model::Message>() {
                    previous_message.chat_().disconnect(handler_id);
                }
            }
            for handler_id in imp.properties_handler_ids.borrow_mut().drain(..) {
                previous.disconnect(handler_id);
            }
        } else {
            debug_assert!(imp.properties_handler_ids.borrow().is_empty());
        }

        // The `can_be_*` properties of a message are fetched lazily, when its
        // context menu is opened. Update the actions whenever they change.
        if let Some(message) = self.message().downcast_ref::<model::Message>() {
            let obj_weak = self.downgrade();

            for pspec_name in [
                "can-be-edited",
                "can-be-deleted-only-for-self",
                "can-be-deleted-for-all-users",
                "can-be-pinned",
                "is-pinned",
                "deleted-at",
                "is-edited",
                // The vote of the user and the state of a poll.
                "content",
            ] {
                let obj_weak = obj_weak.clone();

                let handler_id = message.connect_notify_local(Some(pspec_name), move |_, _| {
                    if let Some(obj) = obj_weak.upgrade() {
                        obj.update_actions();
                    }
                });
                imp.properties_handler_ids.borrow_mut().push(handler_id);
            }

            // Reactions availability is a chat-level setting. Update the
            // actions whenever the chat's `available-reactions` changes.
            let handler_id =
                message
                    .chat_()
                    .connect_notify_local(Some("available-reactions"), move |_, _| {
                        if let Some(obj) = obj_weak.upgrade() {
                            obj.update_actions();
                        }
                    });
            imp.chat_properties_handler_id.replace(Some(handler_id));
        }

        self.update_actions();

        self.notify("message");
    }

    fn can_reply_to_message(&self) -> bool {
        if let Some(message) = self.message().downcast_ref::<model::Message>() {
            !message.is_deleted() && can_send_messages_in_chat(&message.chat_())
        } else {
            false
        }
    }

    fn can_edit_message(&self) -> bool {
        if let Some(message) = self.message().downcast_ref::<model::Message>() {
            let is_text_message = matches!(
                message.content().0,
                tdlib::enums::MessageContent::MessageText(_)
            );

            // TODO: Support more message types in the future
            is_text_message
                && !message.is_deleted()
                && message.can_be_edited()
                && can_send_messages_in_chat(&message.chat_())
        } else {
            false
        }
    }

    /// Prepares the actions of this message for a hotkey, as the context
    /// menu does: the properties of the message, the file to save.
    pub(crate) fn prepare_keyboard_action(&self) {
        self.prepare_message_menu();
        self.set_save_target(self.message().downcast().ok());
        self.set_menu_link(None);
    }

    /// Opens the context menu of this message, as from the keyboard.
    pub(crate) fn show_menu(&self) {
        let content = self.imp().content.borrow().clone();
        if let Some(base) = content.and_downcast::<MessageBase>() {
            base.open_menu();
        }
    }

    /// Prepares the context menu of this message.
    ///
    /// The `can_be_*` properties of a message are only fetched when its
    /// context menu is opened, instead of for every message in the history.
    fn prepare_message_menu(&self) {
        if let Some(message) = self.message().downcast_ref::<model::Message>() {
            message.fetch_properties();
        }

        // The selection is taken now, as opening the menu may clear it.
        let quote = self.selected_quote();
        self.action_set_enabled("message-row.reply-quote", quote.is_some());
        self.imp().menu_quote.replace(quote);
    }

    /// Sets the message whose file the menu about to be shown saves.
    pub(super) fn set_save_target(&self, message: Option<model::Message>) {
        let savable = message.as_ref().is_some_and(|m| {
            !m.is_deleted() && super::save_media::message_savable_file(m).is_some()
        });
        self.imp().save_target.replace(message);
        self.action_set_enabled("message-row.save", savable);
    }

    /// Sets the URI of the link the menu about to be shown is opened on: the
    /// menu gets the item that copies it.
    pub(super) fn set_menu_link(&self, uri: Option<&str>) {
        let link = uri.and_then(message_link::copied_link);
        for kind in LinkKind::ALL {
            self.action_set_enabled(
                kind.action(),
                link.as_ref()
                    .is_some_and(|(link_kind, _)| *link_kind == kind),
            );
        }
        self.imp().menu_link.replace(link);
    }

    fn copy_link(&self) {
        let Some((kind, text)) = self.imp().menu_link.borrow().clone() else {
            return;
        };
        self.clipboard().set_text(&text);
        utils::show_toast(
            self,
            match kind {
                LinkKind::Url => gettext("Link copied to clipboard"),
                _ => gettext("Copied to clipboard"),
            },
        );
    }

    fn save_file(&self) {
        let Some(message) = self.imp().save_target.borrow().clone() else {
            return;
        };
        let Some(file) = super::save_media::message_savable_file(&message) else {
            return;
        };
        super::save_media::save(self, &message.chat_().session_(), file);
    }

    fn copy_text(&self) {
        let labels = self.message_labels();
        let selected = labels.iter().find_map(ui::MessageLabel::selected_text);

        let text = selected.unwrap_or_else(|| {
            if let [label] = labels.as_slice() {
                return label.plain_text();
            }
            // The texts and tables of a rich message are in several labels.
            match self.message().downcast_ref::<model::Message>() {
                Some(message) => match message.content().0 {
                    tdlib::enums::MessageContent::MessageRichMessage(content) => {
                        crate::rich_message::plain_text(&content.message)
                    }
                    _ => labels.first().map(|l| l.plain_text()).unwrap_or_default(),
                },
                None => labels.first().map(|l| l.plain_text()).unwrap_or_default(),
            }
        });

        if text.is_empty() {
            return;
        }

        self.clipboard().set_text(&text);
        utils::show_toast(self, gettext("Copied to clipboard"));
    }

    fn update_actions(&self) {
        let message = self.message().downcast::<model::Message>().ok();
        let is_deleted = message.as_ref().is_some_and(model::Message::is_deleted);

        self.action_set_enabled("message-row.reply", self.can_reply_to_message());
        self.action_set_enabled("message-row.edit", self.can_edit_message());
        // Deleted messages can neither be forwarded nor deleted again with
        // the others, so they are not selected.
        self.action_set_enabled(
            "message-row.select",
            message.is_some() && !is_deleted && !(self.selection_active() && self.is_selected()),
        );

        // Whether TDLib lets the message be forwarded is asked when the menu
        // opens and answered later, so the chat picker refuses the others.
        // While selecting, the selection is forwarded.
        self.action_set_enabled(
            "message-row.forward",
            message.is_some() && !is_deleted && !self.selection_active(),
        );

        // In the Saved Messages the message is saved already.
        self.action_set_enabled(
            "message-row.save-to-saved-messages",
            message
                .as_ref()
                .is_some_and(|message| !message.chat_().is_own_chat())
                && !is_deleted
                && !self.selection_active(),
        );

        if let Some(message) = &message {
            self.action_set_enabled(
                "message-row.delete",
                !is_deleted && message.can_be_deleted_only_for_self(),
            );
            self.action_set_enabled(
                "message-row.revoke-delete",
                !is_deleted && message.can_be_deleted_for_all_users(),
            );
        } else {
            self.action_set_enabled("message-row.delete", false);
            self.action_set_enabled("message-row.revoke-delete", false);
        }

        self.action_set_enabled(
            "message-row.react-menu",
            !is_deleted && message.as_ref().is_some_and(|m| m.chat_().can_react()),
        );
        let can_pin = !is_deleted
            && !self.selection_active()
            && message.as_ref().is_some_and(|m| m.can_be_pinned());
        let is_pinned = message.as_ref().is_some_and(model::Message::is_pinned);
        self.action_set_enabled("message-row.pin", can_pin && !is_pinned);
        self.action_set_enabled("message-row.unpin", can_pin && is_pinned);
        self.action_set_enabled("message-row.forget-deleted", is_deleted);
        let poll = message
            .as_ref()
            .filter(|_| !is_deleted)
            .and_then(model::Message::poll);
        self.action_set_enabled(
            "message-row.retract-vote",
            poll.as_ref().is_some_and(poll::can_retract_vote),
        );
        self.action_set_enabled(
            "message-row.stop-poll",
            poll.as_ref().is_some_and(|poll| !poll.is_closed)
                && message
                    .as_ref()
                    .is_some_and(|m| m.is_outgoing() && m.can_be_edited()),
        );
        self.action_set_enabled(
            "message-row.show-edit-history",
            message.as_ref().is_some_and(|message| {
                message.is_edited()
                    && message.chat_().session().is_some_and(|session| {
                        session
                            .message_archive()
                            .is_enabled_for(message.chat_().id())
                    })
            }),
        );

        if is_deleted {
            self.add_css_class("deleted-message");
        } else {
            self.remove_css_class("deleted-message");
        }
    }

    fn update_content(&self, message: glib::Object) {
        use tdlib::enums::MessageContent::*;

        let is_outgoing = if let Some(message_) = message.downcast_ref::<model::Message>() {
            // Do not mark channel messages as outgoing
            let is_outgoing = match message_.chat_().chat_type() {
                model::ChatType::Supergroup(data) if data.is_channel() => false,
                _ => message_.is_outgoing(),
            };

            if message_.media_album().is_some_and(|album| album.len() >= 2) {
                // The message represents a media album, which is displayed as
                // a grid of tiles instead of as its individual content.
                self.update_specific_content::<_, ui::MessageMediaAlbum>(message_);
            } else {
                match message_.content().0 {
                    MessageAnimation(_) | MessageVideo(_) => {
                        self.update_specific_content::<_, ui::MessageVideo>(message_);
                    }
                    MessageAnimatedEmoji(data)
                        if data
                            .animated_emoji
                            .sticker
                            .clone()
                            .map(|s| {
                                matches!(
                                    s.format,
                                    tdlib::enums::StickerFormat::Webp
                                        | tdlib::enums::StickerFormat::Tgs
                                        | tdlib::enums::StickerFormat::Webm
                                )
                            })
                            .unwrap_or_default() =>
                    {
                        self.update_specific_content::<_, ui::MessageSticker>(message_);
                    }
                    MessageLocation(_) | MessageLiveLocation(_) => {
                        self.update_specific_content::<_, ui::MessageLocation>(message_);
                    }
                    MessagePhoto(_) => {
                        self.update_specific_content::<_, ui::MessagePhoto>(message_);
                    }
                    MessageSticker(data)
                        if matches!(
                            data.sticker.format,
                            tdlib::enums::StickerFormat::Webp
                                | tdlib::enums::StickerFormat::Tgs
                                | tdlib::enums::StickerFormat::Webm
                        ) =>
                    {
                        self.update_specific_content::<_, ui::MessageSticker>(message_);
                    }
                    MessageDocument(_) | MessageAudio(_) => {
                        self.update_specific_content::<_, ui::MessageDocument>(message_);
                    }
                    MessageVoiceNote(_) => {
                        self.update_specific_content::<_, ui::MessageVoiceNote>(message_);
                    }
                    MessageVenue(_) => {
                        self.update_specific_content::<_, ui::MessageVenue>(message_);
                    }
                    MessageGift(_)
                    | MessageUpgradedGift(_)
                    | MessageRefundedUpgradedGift(_)
                    | MessageGiftedPremium(_)
                    | MessagePremiumGiftCode(_)
                    | MessageGiftedStars(_) => {
                        self.update_specific_content::<_, ui::MessageGift>(message_);
                    }
                    MessagePoll(_) => {
                        self.update_specific_content::<_, ui::MessagePoll>(message_);
                    }
                    _ => {
                        self.update_specific_content::<_, ui::MessageText>(&message);
                    }
                }
            }

            is_outgoing
        } else {
            self.update_specific_content::<_, ui::MessageText>(&message);
            false
        };

        let imp = self.imp();
        imp.inline_keyboard
            .set_message(message.downcast_ref::<model::Message>());
        // Sent via an inline bot: the keyboard follows the outgoing bubble.
        if is_outgoing {
            imp.inline_keyboard.add_css_class("outgoing");
        } else {
            imp.inline_keyboard.remove_css_class("outgoing");
        }

        imp.column.set_halign(if is_outgoing {
            gtk::Align::End
        } else {
            gtk::Align::Start
        });
    }

    fn update_specific_content<M, B>(&self, message: &M)
    where
        B: MessageBaseExt<Message = M>,
    {
        let mut content_ref = self.imp().content.borrow_mut();
        match content_ref.as_ref().and_then(|c| c.downcast_ref::<B>()) {
            Some(content) => {
                content.set_message(message);
            }
            None => {
                if let Some(old_content) = &*content_ref {
                    // Do not leave a text view behind in a discarded label
                    for label in find_message_labels(old_content) {
                        label.set_text_selectable(false);
                    }
                    old_content.unparent();
                }
                let text_selectable = self.imp().text_selectable.get();
                log::debug!(
                    "Row::update_specific_content: creating {}",
                    std::any::type_name::<B>(),
                );

                let content = B::new(message);

                // Above the inline keyboard
                let imp = self.imp();
                content.insert_before(&imp.column, Some(&imp.inline_keyboard));

                *content_ref = Some(content.upcast());
                drop(content_ref);
                // The new content has a new label
                for label in self.message_labels() {
                    label.set_selecting(self.selection_active());
                }
                if text_selectable {
                    self.apply_text_selectable();
                }
            }
        }
    }
}

/// Whether a press in the selection mode toggles the message on release. A
/// touch toggles on every tap, a mouse not on the second press of a double
/// click.
fn press_arms_toggle(is_touch: bool, n_press: i32) -> bool {
    is_touch || n_press == 1
}

/// Whether a click on a row selects it, see `Row::on_selection_pressed`.
fn selection_click_wanted(active: bool, ctrl: bool) -> bool {
    active || ctrl
}

/// The labels with the text of a message, in their order.
fn find_message_labels(widget: &gtk::Widget) -> Vec<ui::MessageLabel> {
    if let Some(label) = widget.downcast_ref::<ui::MessageLabel>() {
        return vec![label.clone()];
    }

    std::iter::successors(widget.first_child(), |child| child.next_sibling())
        .flat_map(|child| find_message_labels(&child))
        .collect()
}

pub(super) fn can_send_messages_in_chat(chat: &model::Chat) -> bool {
    use tdlib::enums::ChatMemberStatus::*;
    let member_status = match chat.chat_type() {
        model::ChatType::Supergroup(supergroup) => Some(supergroup.status()),
        model::ChatType::BasicGroup(supergroup) => Some(supergroup.status()),
        _ => None,
    };
    member_status
        .map(|s| match s.0 {
            Creator(_) => true,
            Administrator(_) => true,
            Member(_) => chat.permissions().0.can_send_basic_messages,
            Restricted(data) => {
                chat.permissions().0.can_send_basic_messages
                    && data.permissions.can_send_basic_messages
            }
            Left => false,
            Banned(_) => false,
        })
        .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A click selects a row in the selection mode, or with Ctrl.
    #[test]
    fn taps_toggle_every_time() {
        assert!(press_arms_toggle(false, 1));
        assert!(!press_arms_toggle(false, 2));
        assert!(press_arms_toggle(true, 1));
        assert!(press_arms_toggle(true, 2));
        assert!(press_arms_toggle(true, 3));
    }

    #[test]
    fn selection_click_wanted() {
        assert!(!super::selection_click_wanted(false, false));
        assert!(super::selection_click_wanted(false, true));
        assert!(super::selection_click_wanted(true, false));
        assert!(super::selection_click_wanted(true, true));
    }
}

/// The checks of the message rows that need GTK, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_checks() {
    rows_gtk_check();
    deleted_rows_gtk_check();
    selection_row_gtk_check();
    bubble::gtk_check();
    voice::gtk_check();
    media_video_tile::gtk_check();
    label::gtk_check();
    rich_table::gtk_check();
    links_and_tables_gtk_check();
    reactions_chooser::gtk_check();
    reaction_icon::gtk_check();
    quick_reactions::gtk_check();
    base::gtk_check();
    video::gtk_check();
    document::gtk_check();

    eprintln!("message label lookup for Copy Text");

    // The text of a message is found wherever its label sits in the
    // content widget, e.g. below the media of a caption.
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&gtk::Picture::new());
    let inner = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(&inner);
    assert!(find_message_labels(content.upcast_ref()).is_empty());

    let label: ui::MessageLabel = glib::Object::new();
    inner.append(&label);
    assert_eq!(find_message_labels(content.upcast_ref()), [label.clone()]);
    assert_eq!(find_message_labels(label.upcast_ref()), [label]);
}

/// The items that copy a link, and a rich message with a table.
#[cfg(test)]
fn links_and_tables_gtk_check() {
    use crate::model::test_support::*;

    isolated(|| {
        eprintln!("message menu: copy the link it was opened on");

        let session = session();
        let chat = add_chat(&session, ME);
        let message_ = model::Message::new(&chat, message(ME, 1, DAY, 0, text("@user137")));
        // The toasts about the copied text need an overlay.
        let overlay = adw::ToastOverlay::new();
        let row = Row::new(message_.upcast_ref());
        overlay.set_child(Some(&row));
        let copied = |row: &Row| {
            glib::MainContext::default()
                .block_on(row.clipboard().read_text_future())
                .unwrap()
                .unwrap()
                .to_string()
        };
        for (uri, action, expected) in [
            (
                utils::username_link("user137"),
                "message-row.copy-username",
                "@user137",
            ),
            (
                "https://example.com/?a=1&b=137".to_owned(),
                "message-row.copy-link",
                "https://example.com/?a=1&b=137",
            ),
        ] {
            row.set_menu_link(Some(&uri));
            row.activate_action(action, None).unwrap();
            assert_eq!(copied(&row), expected);
        }
        // Without a link there is nothing to copy but the text.
        row.set_menu_link(None);
        row.activate_action("message-row.copy-text", None).unwrap();
        let _ = row.activate_action("message-row.copy-link", None);
        assert_eq!(copied(&row), "@user137");

        eprintln!("message menu: reply with a quote of the selected text");

        let quote_of = |row: &Row| {
            row.selected_quote()
                .map(|(id, quote)| (id, quote.text.text, quote.position))
        };
        let quoted = model::Message::new(&chat, message(ME, 3, DAY, 0, text("a 😀 <b> 137")));
        let row = Row::new(quoted.upcast_ref());
        assert_eq!(quote_of(&row), None, "nothing is selected");
        // The label and the text view of a single selected message.
        for selectable in [false, true] {
            row.set_selection_state(selectable, selectable, selectable);
            assert_eq!(row.active_text_view().is_some(), selectable);
            row.select_text(4, 11);
            assert_eq!(quote_of(&row), Some((3, "<b> 137".to_owned(), 5)));
            // Up to the end, with the room of the time and the ticks.
            row.select_text(8, 12);
            assert_eq!(quote_of(&row), Some((3, "137".to_owned(), 9)));
        }

        // The caption of an album belongs to one of its messages.
        let album = model::MediaAlbum::new(1);
        for (id, caption) in [(4, "caption"), (5, "")] {
            album.add_message(model::Message::new(
                &chat,
                message(ME, id, DAY, 1, photo(caption)),
            ));
        }
        let (id, caption) = album.caption_text().unwrap();
        assert_eq!((id, caption.text.as_str()), (4, "caption"));

        add_user(&session, 137);
        let secret = add_secret_chat(&session, 1370, 1, 137);
        let row = Row::new(
            model::Message::new(&secret, message(1370, 1, DAY, 0, text("secret"))).upcast_ref(),
        );
        row.select_text(0, 6);
        assert!(row.message_labels()[0].selected_text().is_some());
        assert_eq!(quote_of(&row), None, "secret chats have no quotes");

        eprintln!("message rows: tables of rich messages");

        let plain = |text: &str| {
            tdlib::enums::RichText::Plain(tdlib::types::RichTextPlain {
                text: text.to_owned(),
            })
        };
        let cell = |text: &str| tdlib::types::PageBlockTableCell {
            text: Some(plain(text)),
            is_header: false,
            colspan: 1,
            rowspan: 1,
            align: tdlib::enums::PageBlockHorizontalAlignment::Left,
            valign: tdlib::enums::PageBlockVerticalAlignment::Top,
        };
        let content =
            tdlib::enums::MessageContent::MessageRichMessage(tdlib::types::MessageRichMessage {
                message: tdlib::types::RichMessage {
                    blocks: vec![
                        tdlib::enums::PageBlock::Paragraph(tdlib::types::PageBlockParagraph {
                            text: plain("before"),
                        }),
                        tdlib::enums::PageBlock::Table(tdlib::types::PageBlockTable {
                            caption: None,
                            cells: vec![vec![cell("n"), cell("137")]],
                            is_bordered: true,
                            is_striped: false,
                            is_compact: false,
                        }),
                    ],
                    is_rtl: false,
                    is_full: true,
                },
            });
        let rich = model::Message::new(&chat, message(ME, 2, DAY, 0, content));
        let row = Row::new(rich.upcast_ref());
        overlay.set_child(Some(&row));
        let texts: Vec<_> = row
            .message_labels()
            .iter()
            .map(|l| l.plain_text())
            .collect();
        assert_eq!(texts, ["before", "n", "137", ""]);
        row.activate_action("message-row.copy-text", None).unwrap();
        assert_eq!(copied(&row), "before\nn │ 137");

        // The row is reused for a plain message: the table is gone.
        row.set_message(message_.clone().upcast());
        assert_eq!(row.message_labels().len(), 1);
    });
}

/// Which widget a message row shows, the Replies chat avatars and Copy Text.
#[cfg(test)]
fn deleted_rows_gtk_check() {
    use crate::model::test_support::*;

    eprintln!("message rows: deleted messages of the archive");

    isolated(|| {
        let session = session();
        let chat = add_chat(&session, ME);
        session.message_archive().set_enabled(true);
        let _history = model::ChatHistoryModel::new(&chat);
        new_message(&session, message(ME, 1, DAY, 0, text("137")));
        let message = chat.message(1).unwrap();
        let row = Row::new(message.upcast_ref());
        assert!(!row.has_css_class("deleted-message"));

        // The shown row follows the deletion, and the deleted message can
        // only be removed from the archive.
        delete_messages(&session, ME, &[1]);
        assert!(message.is_deleted());
        assert!(row.has_css_class("deleted-message"));
        assert!(!row.can_reply_to_message());
        assert!(!row.selection_click_wanted_now(true));

        let removed = std::rc::Rc::new(std::cell::Cell::new(false));
        chat.connect_deleted_message(glib::clone!(
            #[strong]
            removed,
            move |_, _| removed.set(true)
        ));
        row.activate_action("message-row.forget-deleted", None)
            .unwrap();
        assert!(removed.get(), "the deleted message was not removed");
        let context = glib::MainContext::ref_thread_default();
        assert!(context.block_on(message.versions()).is_empty());
    });
}

#[cfg(test)]
fn rows_gtk_check() {
    use adw::prelude::*;

    use crate::model::test_support::*;

    eprintln!("message rows: live locations, albums, Replies avatars, Copy Text");

    const REPLIES: i64 = 1271266957;

    isolated(|| {
        let session = session();
        let chat = add_chat(&session, ME);
        let history = model::ChatHistoryModel::new(&chat);
        let content = |row: &Row| row.imp().content.borrow().clone().unwrap();

        // A live location is shown like a location (#6a322b1f).
        let live = model::Message::new(&chat, message(ME, 1, DAY, 0, live_location(900)));
        let row = Row::new(live.upcast_ref());
        assert!(content(&row).is::<ui::MessageLocation>());

        // A live location of a chat (a channel post, an anonymous
        // administrator) shows the avatar of the chat instead of panicking.
        let mut td_live = message(ME, 2, DAY, 0, live_location(900));
        td_live.sender_id =
            tdlib::enums::MessageSender::Chat(tdlib::types::MessageSenderChat { chat_id: ME });
        let live = model::Message::new(&chat, td_live);
        let row = Row::new(live.upcast_ref());
        assert!(content(&row).is::<ui::MessageLocation>());
        let marker = ui::AvatarMapMarker::from(&live.sender());
        assert_eq!(marker.user(), None);
        assert_freed(row, "a message row of a location");

        // Albums of two or more are shown as an album grid (eaa45b1e), and
        // the row follows when its representative changes.
        new_message(&session, message(ME, 10, DAY, 77, photo("")));
        let first = chat.message(10).unwrap();
        let row = Row::new(first.upcast_ref());
        assert!(content(&row).is::<ui::MessagePhoto>());
        new_message(&session, message(ME, 11, DAY, 77, photo("")));
        let row = Row::new(first.upcast_ref());
        assert!(content(&row).is::<ui::MessageMediaAlbum>());

        // In the Replies chat, a reply shows the avatar of its original
        // author (#467).
        add_user(&session, REPLIES);
        add_user(&session, 42);
        let replies = add_private_chat(&session, REPLIES, REPLIES, "Replies");
        let mut td_reply = message(REPLIES, 1, DAY, 0, text("a reply"));
        td_reply.sender_id =
            tdlib::enums::MessageSender::User(tdlib::types::MessageSenderUser { user_id: REPLIES });
        td_reply.is_outgoing = false;
        td_reply.forward_info = forwarded_from(42);
        let reply = model::Message::new(&replies, td_reply);
        let row = Row::new(reply.upcast_ref());
        let avatar = row.imp().avatar.borrow().clone().expect("an avatar");
        let user = avatar.item().and_downcast::<model::User>().unwrap();
        assert_eq!(user.id(), 42);

        // Copy Text puts the plain text of the message on the clipboard and
        // says so (743880f7).
        let overlay = adw::ToastOverlay::new();
        let text_message = model::Message::new(&chat, message(ME, 2, DAY, 0, text("copy *me*")));
        let row = Row::new(text_message.upcast_ref());
        overlay.set_child(Some(&row));
        row.activate_action("message-row.copy-text", None).unwrap();
        let copied = glib::MainContext::default()
            .block_on(row.clipboard().read_text_future())
            .unwrap()
            .map(|t| t.to_string());
        assert_eq!(copied.as_deref(), Some("copy *me*"));

        // With a selection in the text view of the single selected message,
        // Copy Text copies the selection (and not the whole text).
        row.set_selection_state(true, true, true);
        let buffer = row.active_text_view().expect("a text view").buffer();
        buffer.select_range(&buffer.iter_at_offset(6), &buffer.iter_at_offset(8));
        row.activate_action("message-row.copy-text", None).unwrap();
        let copied = glib::MainContext::default()
            .block_on(row.clipboard().read_text_future())
            .unwrap()
            .map(|t| t.to_string());
        assert_eq!(copied.as_deref(), Some("me"));
        // A content type switch of the selected message keeps exactly one
        // text view, on the label of the new content.
        let old_label = find_message_labels(&content(&row)).remove(0);
        new_message(&session, message(ME, 3, DAY, 0, photo("a caption")));
        let photo_message = chat.message(3).unwrap();
        row.set_message(photo_message.upcast());
        assert!(
            old_label.text_view().is_none(),
            "the old label lost its text view"
        );
        let views = |row: &Row| row.active_text_views().len();
        assert_eq!(views(&row), 1, "the caption of the photo has the view");
        row.set_message(text_message.clone().upcast());
        assert_eq!(views(&row), 1, "back to text: one text view");
        row.set_selection_state(false, false, false);
        assert!(row.active_text_view().is_none());

        drop(history);
    });
}

/// The check mark of a row in the selection mode and the Select menu item.
#[cfg(test)]
fn selection_row_gtk_check() {
    use crate::model::test_support::*;

    eprintln!("selection mode: row check mark follows recycling");

    isolated(|| {
        let session = session();
        let chat = add_chat(&session, ME);
        // The history keeps the messages alive, the chat only holds them weakly.
        let history = model::ChatHistoryModel::new(&chat);
        new_message(&session, message(ME, 1, DAY, 0, text("one")));
        new_message(&session, message(ME, 2, DAY, 0, text("two")));
        let (one, two) = (chat.message(1).unwrap(), chat.message(2).unwrap());

        let row = Row::new(one.upcast_ref());
        let check = row.imp().check.clone();
        assert!(
            !check.is_visible(),
            "no check mark outside the selection mode"
        );
        assert!(row.first_child() == Some(check.clone().upcast()));

        row.set_selection_state(true, true, false);
        assert!(check.is_visible());
        assert!(check.has_css_class("selected"));
        assert!(row.has_css_class("selected-message"));

        // The list view reuses the row for another message, which is not
        // selected: the state is computed from the new item.
        let selection = ui::MessageSelection::default();
        selection.set_chat(Some(&chat));
        selection.toggle(&[1]);
        let history_row = ui::ChatHistoryRow::new();
        history_row.set_item(Some(
            model::ChatHistoryItem::for_message(two.clone()).upcast(),
        ));
        let row = history_row.child().and_downcast::<Row>().unwrap();
        row.set_selection_state(true, true, false);
        history_row.sync_selection_with(&selection);
        assert!(row.imp().check.is_visible());
        assert!(!row.imp().check.has_css_class("selected"));
        assert!(!row.has_css_class("selected-message"));

        history_row.set_item(Some(
            model::ChatHistoryItem::for_message(one.clone()).upcast(),
        ));
        history_row.sync_selection_with(&selection);
        assert!(row.imp().check.has_css_class("selected"));
        drop(history);
    });

    eprintln!("selection mode: taps, long press and the Select item of a row");
    isolated(|| {
        let session = session();
        add_user(&session, 42);
        let chat = add_private_chat(&session, 42, 42, "Alice");
        let history = ui::ChatHistory::new();
        history.set_chat(Some(&chat));
        for id in 1..=2 {
            new_message(&session, message(42, id, DAY + id as i32, 0, text("text")));
        }
        let row = Row::new(chat.message(1).unwrap().upcast_ref());
        row.set_parent(&history);
        let click = row.imp().selection_click.clone();
        let tap = |n_press: i32| {
            click.emit_by_name::<()>("pressed", &[&n_press, &5f64, &5f64]);
            click.emit_by_name::<()>("released", &[&n_press, &5f64, &5f64]);
        };
        let claims = || row.imp().claims.get();
        let toggle = |id: i64| {
            history
                .activate_action("chat-history.toggle-selection", Some(&id.to_variant()))
                .unwrap()
        };

        // A plain click is for the links and the media below, not for the row.
        tap(1);
        assert!(!history.selection().active());
        assert_eq!(claims(), 0, "nothing is claimed outside the mode");

        // In the mode a tap toggles the message and claims the sequence, so
        // that the link or media below does not activate.
        toggle(2);
        row.set_selection_state(true, false, false);
        tap(1);
        assert_eq!(history.selection().ids(), [1, 2]);
        assert_eq!(claims(), 2, "claimed on press and on release");
        tap(1);
        assert_eq!(history.selection().ids(), [2]);

        // The second press of a double click with a mouse is claimed only.
        let before = claims();
        tap(2);
        assert_eq!(
            history.selection().ids(),
            [2],
            "no toggle by a double click"
        );
        assert_eq!(claims(), before + 1, "but claimed on press");

        // Links must not take the tap of a message that is being selected.
        let label = row.message_labels().remove(0);
        assert_eq!(label.links_work(), (false, false));
        row.set_selection_state(false, false, false);
        assert_eq!(label.links_work(), (true, true));
        row.set_selection_state(true, false, false);

        // The Select item of an already selected message would deselect it.
        assert!(row.activate_action("message-row.select", None).is_ok());
        assert_eq!(history.selection().ids(), [1, 2], "Select selects");
        row.set_selection_state(true, true, false);
        row.activate_action("message-row.select", None).unwrap();
        assert_eq!(
            history.selection().ids(),
            [1, 2],
            "no Select item for a selected message"
        );
        history.selection().clear();
        row.set_selection_state(false, false, false);

        // A long press starts the mode with the message.
        let long_press = row
            .imp()
            .content
            .borrow()
            .as_ref()
            .unwrap()
            .observe_controllers()
            .iter::<glib::Object>()
            .find_map(|c| c.ok()?.downcast::<gtk::GestureLongPress>().ok())
            .expect("a long press gesture");
        long_press.emit_by_name::<()>("pressed", &[&5f64, &5f64]);
        assert_eq!(history.selection().ids(), [1]);

        row.unparent();
    });
}
