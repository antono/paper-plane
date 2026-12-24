//! The pinned message bar above the chat history, as in Telegram Desktop.
//!
//! It shows the pinned message above the newest message on screen. Clicking
//! it shows that message in the history, and then the bar the next older
//! pinned message, so that clicks go through them all. The button on the
//! right unpins the only pinned message (or hides the bar for a user who
//! cannot unpin it), or lists them all when there are several.

use std::cell::Cell;
use std::cell::RefCell;
use std::sync::OnceLock;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use glib::clone;
use glib::subclass::Signal;
use gtk::glib;

use super::pinned;
use crate::i18n::ngettext_f;
use crate::model;
use crate::strings;
use crate::types::MessageId;
use crate::utils;

/// For how long after a click on the bar the scroll of the history to the
/// pinned message does not count as a scroll of the user.
const CLICK_SCROLL_GRACE_US: i64 = 1_000_000;

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub(crate) struct PinnedBar {
        pub(super) chat: glib::WeakRef<model::Chat>,
        pub(super) pinned: RefCell<Option<(model::PinnedMessages, glib::SignalHandlerId)>>,
        /// The newest message on screen, if known.
        pub(super) bottom: Cell<Option<MessageId>>,
        /// The pinned message the bar last jumped to, see `shown_pinned`.
        pub(super) clicked: Cell<Option<MessageId>>,
        pub(super) clicked_at: Cell<i64>,
        pub(super) shown: RefCell<Option<model::Message>>,
        pub(super) title: gtk::Label,
        pub(super) text: gtk::Label,
        pub(super) action_button: gtk::Button,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PinnedBar {
        const NAME: &'static str = "PaplPinnedBar";
        type Type = super::PinnedBar;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("pinnedbar");
        }
    }

    impl ObjectImpl for PinnedBar {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![Signal::builder("jump")
                    .param_types([i64::static_type()])
                    .build()]
            })
        }

        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                vec![glib::ParamSpecObject::builder::<model::Chat>("chat")
                    .explicit_notify()
                    .build()]
            })
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
                "chat" => self
                    .obj()
                    .set_chat(value.get::<Option<model::Chat>>().unwrap().as_ref()),
                _ => unimplemented!(),
            }
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "chat" => self.chat.upgrade().to_value(),
                _ => unimplemented!(),
            }
        }

        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_visible(false);

            self.title.set_xalign(0.0);
            self.title.add_css_class("pinned-title");
            self.title.add_css_class("caption-heading");
            self.text.set_xalign(0.0);
            self.text.set_single_line_mode(true);
            self.text.set_ellipsize(gtk::pango::EllipsizeMode::End);

            let labels = gtk::Box::new(gtk::Orientation::Vertical, 0);
            labels.append(&self.title);
            labels.append(&self.text);

            let line = gtk::Box::new(gtk::Orientation::Vertical, 0);
            line.add_css_class("pinned-line");

            let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            content.append(&line);
            content.append(&labels);

            let main_button = gtk::Button::builder()
                .child(&content)
                .hexpand(true)
                .build();
            main_button.add_css_class("flat");
            main_button.add_css_class("pinned-message");
            main_button.connect_clicked(clone!(
                #[weak]
                obj,
                move |_| obj.jump_to_shown()
            ));

            self.action_button.set_valign(gtk::Align::Center);
            self.action_button.add_css_class("flat");
            self.action_button.add_css_class("circular");
            self.action_button.connect_clicked(clone!(
                #[weak]
                obj,
                move |_| obj.on_action()
            ));

            let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            row.append(&main_button);
            row.append(&self.action_button);

            let clamp = adw::Clamp::builder()
                .maximum_size(800)
                .tightening_threshold(600)
                .child(&row)
                .build();
            obj.set_child(Some(&clamp));
        }

        fn dispose(&self) {
            if let Some((pinned, handler)) = self.pinned.take() {
                pinned.disconnect(handler);
            }
        }
    }

    impl WidgetImpl for PinnedBar {}
    impl BinImpl for PinnedBar {}
}

glib::wrapper! {
    pub(crate) struct PinnedBar(ObjectSubclass<imp::PinnedBar>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for PinnedBar {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl PinnedBar {
    pub(crate) fn chat(&self) -> Option<model::Chat> {
        self.imp().chat.upgrade()
    }

    pub(crate) fn set_chat(&self, chat: Option<&model::Chat>) {
        if self.chat().as_ref() == chat {
            return;
        }
        let imp = self.imp();
        if let Some((pinned, handler)) = imp.pinned.take() {
            pinned.disconnect(handler);
        }
        imp.chat.set(chat);
        imp.bottom.set(None);
        imp.clicked.set(None);

        // Forums pin messages per topic, which is not supported yet.
        if let Some(chat) = chat.filter(|chat| !chat.is_forum()) {
            let pinned = chat.pinned_messages();
            pinned.reload();
            let handler = pinned.connect_changed(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_| {
                    obj.imp().clicked.set(None);
                    obj.update();
                }
            ));
            imp.pinned.replace(Some((pinned, handler)));
        }

        self.update();
        self.notify("chat");
    }

    /// The pinned messages of the chat, if the bar follows them.
    fn pinned(&self) -> Option<model::PinnedMessages> {
        self.imp().pinned.borrow().as_ref().map(|(p, _)| p.clone())
    }

    /// The pinned message the bar shows, if it is shown.
    pub(crate) fn shown(&self) -> Option<model::Message> {
        self.imp().shown.borrow().clone()
    }

    /// Tells the bar the newest message on screen.
    pub(crate) fn set_bottom_message(&self, bottom: Option<MessageId>) {
        if self.imp().bottom.replace(bottom) != bottom {
            self.update();
        }
    }

    /// Tells the bar that the user scrolled down, so that it follows the
    /// screen again instead of the pinned message it jumped to.
    pub(crate) fn scrolled_down(&self) {
        let imp = self.imp();
        if imp.clicked.get().is_some()
            && glib::monotonic_time() - imp.clicked_at.get() > CLICK_SCROLL_GRACE_US
        {
            imp.clicked.set(None);
            self.update();
        }
    }

    fn update(&self) {
        let imp = self.imp();
        let (Some(chat), Some(pinned)) = (self.chat(), self.pinned()) else {
            imp.shown.replace(None);
            self.set_visible(false);
            return;
        };
        let messages = pinned.messages();
        let ids: Vec<MessageId> = messages.iter().map(|m| m.id()).collect();
        let hidden = ids
            .first()
            .is_some_and(|top| pinned::bar_hidden(pinned::hidden_pinned_message(chat.id()), *top));
        let index = pinned::shown_pinned(&ids, imp.bottom.get(), imp.clicked.get());
        let Some(index) = index.filter(|_| !hidden) else {
            imp.shown.replace(None);
            self.set_visible(false);
            return;
        };

        let message = &messages[index];
        imp.title.set_label(&pinned::bar_title(index));
        imp.text.set_label(&pinned::preview(message));
        imp.shown.replace(Some(message.clone()));

        if messages.len() == 1 {
            imp.action_button.set_icon_name("window-close-symbolic");
            imp.action_button
                .set_tooltip_text(Some(&gettext("Unpin Message")));
        } else {
            imp.action_button.set_icon_name("view-list-bullet-symbolic");
            imp.action_button.set_tooltip_text(Some(&ngettext_f(
                "{count} Pinned Message",
                "{count} Pinned Messages",
                messages.len() as u32,
                &[("count", &messages.len().to_string())],
            )));
        }
        self.set_visible(true);
    }

    /// Whether the bar is shown, the id of its pinned message (0 if none)
    /// and its title, for the automation of the end-to-end tests.
    pub(crate) fn state(&self) -> (bool, MessageId, String) {
        (
            self.is_visible(),
            self.shown().map_or(0, |m| m.id()),
            self.imp().title.label().to_string(),
        )
    }

    /// Clicks the pinned message, as the user does.
    pub(crate) fn click(&self) {
        self.jump_to_shown();
    }

    fn jump_to_shown(&self) {
        let Some(message) = self.shown() else {
            return;
        };
        let imp = self.imp();
        imp.clicked.set(Some(message.id()));
        imp.clicked_at.set(glib::monotonic_time());
        self.emit_by_name::<()>("jump", &[&message.id()]);
        self.update();
    }

    pub(crate) fn connect_jump<F: Fn(&Self, MessageId) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_local("jump", true, move |values| {
            f(
                &values[0].get::<Self>().unwrap(),
                values[1].get::<MessageId>().unwrap(),
            );
            None
        })
    }

    fn on_action(&self) {
        let (Some(chat), Some(pinned)) = (self.chat(), self.pinned()) else {
            return;
        };
        if pinned.len() > 1 {
            self.show_list(&chat, &pinned);
            return;
        }
        let Some(message) = pinned.top() else {
            return;
        };
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                message.load_properties().await;
                if message.can_be_pinned() {
                    pinned::unpin(&obj, &message).await;
                } else if pinned::hide_bar(&obj, &chat, message.id()).await {
                    obj.update();
                }
            }
        ));
    }

    /// Lists all the pinned messages of the chat in a dialog.
    fn show_list(&self, chat: &model::Chat, pinned: &model::PinnedMessages) {
        let dialog = adw::Dialog::builder()
            .content_width(460)
            .content_height(560)
            .build();
        let header = adw::HeaderBar::new();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .valign(gtk::Align::Start)
            .build();
        list.add_css_class("boxed-list");
        let clamp = adw::Clamp::builder()
            .child(&list)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        toolbar.set_content(Some(&scrolled));

        // "Unpin All" for those who can unpin, "Don't Show" for the others,
        // as at the bottom of the pinned messages of Telegram Desktop.
        let footer_button = gtk::Button::builder()
            .halign(gtk::Align::Center)
            .margin_top(6)
            .margin_bottom(6)
            .sensitive(false)
            .label(gettext("Unpin All Messages"))
            .build();
        footer_button.add_css_class("pill");
        toolbar.add_bottom_bar(&footer_button);
        dialog.set_child(Some(&toolbar));

        let can_unpin = std::rc::Rc::new(Cell::new(false));

        let fill = clone!(
            #[weak]
            dialog,
            #[weak]
            list,
            #[weak]
            footer_button,
            #[weak(rename_to = obj)]
            self,
            move |pinned: &model::PinnedMessages| {
                let messages = pinned.messages();
                if messages.is_empty() {
                    dialog.close();
                    return;
                }
                dialog.set_title(&ngettext_f(
                    "{count} Pinned Message",
                    "{count} Pinned Messages",
                    messages.len() as u32,
                    &[("count", &messages.len().to_string())],
                ));
                if footer_button.has_css_class("destructive-action") {
                    footer_button.set_label(&ngettext_f(
                        "Unpin {count} Message",
                        "Unpin All {count} Messages",
                        messages.len() as u32,
                        &[("count", &messages.len().to_string())],
                    ));
                }
                list.remove_all();
                for message in messages {
                    let row = adw::ActionRow::builder()
                        .use_markup(false)
                        .title(strings::message_sender(&message.sender(), true))
                        .subtitle(pinned::preview(&message))
                        .subtitle_lines(2)
                        .activatable(true)
                        .build();
                    if let Ok(date) = glib::DateTime::from_unix_local(message.date().into()) {
                        if let Ok(date) = date.format("%x") {
                            let label = gtk::Label::new(Some(&date));
                            label.add_css_class("dim-label");
                            label.add_css_class("caption");
                            row.add_suffix(&label);
                        }
                    }
                    let id = message.id();
                    row.connect_activated(clone!(
                        #[weak]
                        dialog,
                        #[weak]
                        obj,
                        move |_| {
                            dialog.close();
                            let imp = obj.imp();
                            imp.clicked.set(Some(id));
                            imp.clicked_at.set(glib::monotonic_time());
                            obj.emit_by_name::<()>("jump", &[&id]);
                            obj.update();
                        }
                    ));
                    list.append(&row);
                }
            }
        );
        fill(pinned);
        let handler = pinned.connect_changed(clone!(
            #[strong]
            fill,
            move |pinned| fill(pinned)
        ));
        let handler = std::rc::Rc::new(RefCell::new(Some(handler)));
        dialog.connect_closed(clone!(
            #[weak]
            pinned,
            #[strong]
            handler,
            move |_| {
                if let Some(handler) = handler.take() {
                    pinned.disconnect(handler);
                }
            }
        ));

        footer_button.connect_clicked(clone!(
            #[weak]
            dialog,
            #[weak]
            chat,
            #[weak]
            pinned,
            #[weak(rename_to = obj)]
            self,
            #[strong]
            can_unpin,
            move |_| {
                let can_unpin = can_unpin.get();
                utils::spawn(clone!(
                    #[weak]
                    dialog,
                    #[weak]
                    obj,
                    async move {
                        if can_unpin {
                            if pinned::unpin_all(&dialog, &chat, pinned.len()).await {
                                dialog.close();
                            }
                        } else if let Some(top) = pinned.top() {
                            if pinned::hide_bar(&dialog, &chat, top.id()).await {
                                dialog.close();
                                obj.update();
                            }
                        }
                    }
                ));
            }
        ));

        // Whether the user can unpin is asked to TDLib.
        if let Some(top) = pinned.top() {
            utils::spawn(clone!(
                #[weak]
                footer_button,
                #[weak]
                pinned,
                #[strong]
                can_unpin,
                async move {
                    top.load_properties().await;
                    can_unpin.set(top.can_be_pinned());
                    let count = pinned.len();
                    if top.can_be_pinned() {
                        footer_button.add_css_class("destructive-action");
                        footer_button.set_label(&ngettext_f(
                            "Unpin {count} Message",
                            "Unpin All {count} Messages",
                            count as u32,
                            &[("count", &count.to_string())],
                        ));
                    } else {
                        footer_button.set_label(&gettext("Don't Show Pinned Messages"));
                    }
                    footer_button.set_sensitive(true);
                }
            ));
        }

        dialog.present(Some(self));
    }
}
