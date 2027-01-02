use std::cell::Cell;
use std::cell::OnceCell;
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::OnceLock;

use adw::prelude::*;
use adw::subclass::prelude::*;
use futures::Future;
use gettextrs::gettext;
use glib::clone;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::CompositeTemplate;

use super::message_selection;
use super::message_selection::MessageSelection;
use crate::expressions;
use crate::hotkeys;
use crate::i18n::gettext_f;
use crate::i18n::ngettext_f;
use crate::model;
use crate::types::MessageId;
use crate::ui;
use crate::utils;

/// Where the topic bars are shown, as (left, top), for the value of the
/// `forum-topics-position` setting and the width of the view.
fn topics_bar_placement(position: &str, narrow: bool) -> (bool, bool) {
    match position {
        "left" => (true, false),
        "top" => (false, true),
        "hidden" => (false, false),
        _ => (!narrow, narrow),
    }
}

/// The messages to load next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Load {
    Older,
    Newer,
}

/// Which messages are to be loaded for a view at `value`, `page_size` high,
/// of a list `upper` high, when the history has older (`has_older`) or
/// newer (`has_newer`) messages than the loaded ones. `None` when nothing
/// is to be loaded.
///
/// The list is reversed: a small value means that the oldest loaded message
/// is close, a value close to the upper limit that the newest one is. Older
/// messages are loaded well before the view reaches them, see
/// `PRELOAD_OLDER_PAGES`. A list that is not two views high has both ends
/// close, also when it cannot be scrolled at all: then the newer messages,
/// which the chat was opened for, come first.
fn wanted_load(
    value: f64,
    page_size: f64,
    upper: f64,
    has_older: bool,
    has_newer: bool,
) -> Option<Load> {
    // Not laid out yet.
    if page_size <= 0.0 {
        return None;
    }
    let short = upper <= page_size * 2.0;
    let near_oldest = short || value < page_size * PRELOAD_OLDER_PAGES;
    let near_newest = short || value + page_size * 2.0 >= upper;

    if has_newer && near_newest && (short || !(has_older && near_oldest)) {
        Some(Load::Newer)
    } else if has_older && near_oldest {
        Some(Load::Older)
    } else {
        None
    }
}

/// What the scroll-down button does.
#[derive(Debug, PartialEq, Eq)]
enum ScrollDownMove {
    /// The newest messages are loaded: scroll to them.
    ScrollToBottom,
    /// They are not: load the history again at the newest message.
    ReopenAtNewest,
}

/// The messages to edit before (`older`) or after the one that is edited, or
/// all of them from the newest if none is, as indices of `own`, the ids of the
/// messages of the user from the oldest. The nearest is first; not too many, as
/// TDLib is asked about each.
fn edit_candidates(own: &[i64], editing: Option<i64>, older: bool) -> Vec<usize> {
    const MAX: usize = 10;
    match (editing, older) {
        (None, true) => (0..own.len()).rev().take(MAX).collect(),
        (None, false) => Vec::new(),
        (Some(id), true) => (0..own.len())
            .rev()
            .filter(|&i| own[i] < id)
            .take(MAX)
            .collect(),
        (Some(id), false) => (0..own.len()).filter(|&i| own[i] > id).take(MAX).collect(),
    }
}

/// What the scroll-down button does, whether or not the newest messages are
/// loaded. It always ends at the newest message, also with unread messages.
fn scroll_down_move(at_newest: bool) -> ScrollDownMove {
    if at_newest {
        ScrollDownMove::ScrollToBottom
    } else {
        ScrollDownMove::ReopenAtNewest
    }
}

/// The number of messages requested when the viewport is first filled with
/// messages. If it is not enough, smaller chunks are requested until it is.
const INITIAL_LOAD_LIMIT: i32 = 30;

/// The delay, in milliseconds, before the viewed messages are sent to TDLib.
/// Messages are accumulated in the meantime, so that scrolling doesn't issue
/// a TDLib request on every change of the visible messages.
const VIEW_MESSAGES_DELAY_MS: u64 = 150;

/// How many viewport heights above the oldest loaded message the next older
/// messages are requested. They are inserted only once the scroll settles
/// (see `wait_for_scroll_to_settle`), so they are requested early enough to be
/// at hand by then.
const PRELOAD_OLDER_PAGES: f64 = 4.0;

/// How long the position must stay still, with no finger on the screen, for
/// a scroll to count as settled. The kinetic scroll changes it on every frame.
const SCROLL_SETTLE_DELAY_US: i64 = 150_000;
/// The deceleration of a fling, per second, as in `GtkScrolledWindow`.
const FLING_FRICTION: f64 = 4.0;
/// Pixels per second below which a fling stops.
const FLING_MIN_VELOCITY: f64 = 10.0;

/// How long after the last touch event the fingers counted on the screen are
/// no longer believed: an end of a touch that went to a popover or another
/// grab never reaches the history, and the older messages would wait forever.
const TOUCH_STALE_US: i64 = 3_000_000;

/// How far above the bottom, in pixels, the view still counts as at the
/// bottom. The list view leaves the end of a scroll to the bottom a pixel
/// short of it now and then, depending on the heights of the rows: the
/// scroll to the bottom then never ended, and a scroll away from the bottom
/// kept the view sticky and the scroll-down button hidden.
const BOTTOM_TOLERANCE: f64 = 2.0;

/// How long the message that was jumped to stays tinted once it is shown.
const HIGHLIGHT_DURATION: std::time::Duration = std::time::Duration::from_millis(1500);

/// How long, in milliseconds, a new message takes to slide in from the
/// bottom, see `ChatHistory::slide_down`.
const SLIDE_DOWN_DURATION_MS: u32 = 250;

/// What the search in the chat shows, see `ChatHistory::begin_search`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SearchMode {
    /// There is no search.
    #[default]
    Off,
    /// The results, instead of the history.
    Results,
    /// The history at one of the results.
    Message,
}

/// Where the history was when the search began.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SearchOrigin {
    #[default]
    Newest,
    /// At this message, which was the newest one on screen.
    Message(i64),
}

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/session/content/chat_history.ui")]
    pub(crate) struct ChatHistory {
        pub(super) chat: glib::WeakRef<model::Chat>,
        pub(super) chat_handler: RefCell<Option<glib::SignalHandlerId>>,
        /// The forum topic whose messages are shown, if the chat is a forum.
        pub(super) topic: RefCell<Option<model::ForumTopic>>,
        pub(super) topic_name_handler: RefCell<Option<glib::SignalHandlerId>>,
        /// The handlers that follow the unread messages and mentions of the
        /// chat, or of its topic, for the corner buttons.
        pub(super) unread_handlers: RefCell<Vec<(glib::Object, glib::SignalHandlerId)>>,
        pub(super) model: RefCell<Option<model::ChatHistoryModel>>,
        /// Follows the messages of `model` for the "New Messages" bar.
        pub(super) model_handler: RefCell<Option<glib::SignalHandlerId>>,
        /// The last read message when the chat, or its topic, was opened
        /// with unread messages, or 0. The messages after it are new.
        pub(super) new_messages_after: Cell<i64>,
        /// The oldest new message shown, which the "New Messages" bar is
        /// above, or 0.
        pub(super) first_new_message_id: Cell<i64>,
        pub(super) message_menu: OnceCell<gtk::PopoverMenu>,
        pub(super) quick_reactions: OnceCell<ui::QuickReactions>,
        pub(super) is_auto_scrolling: Cell<bool>,
        /// The furthest position the scroll to the bottom reached. It only
        /// goes down, so a scroll up from there is the user's, and ends it.
        pub(super) auto_scroll_value: Cell<f64>,
        /// The scroll to the bottom that slides a new message in, while it
        /// runs, see `ChatHistory::slide_down`.
        pub(super) slide_animation: RefCell<Option<adw::TimedAnimation>>,
        pub(super) is_loading_messages: Cell<bool>,
        /// Whether the load in flight is one that a scroll started. The
        /// scrolls during it still update `sticky`: older messages wait for
        /// the scroll to settle, and a scroll away from the bottom in the
        /// meantime was missed, so that the view was pulled back down.
        pub(super) is_scroll_loading: Cell<bool>,
        /// Whether the history opened at its newest messages is filled, see
        /// `update_scroll_down_button`.
        pub(super) is_filling: Cell<bool>,
        pub(super) sticky: Cell<bool>,
        /// The fingers on the touchscreen over the history.
        pub(super) active_touches: Cell<u32>,
        /// When the last touch event arrived, in the monotonic time of GLib.
        pub(super) last_touch_time: Cell<i64>,
        /// When the scroll position last changed, in the monotonic time of
        /// GLib, see `wait_for_scroll_to_settle`.
        pub(super) last_scroll_time: Cell<i64>,
        /// The touch scroll, see `setup_touch_scrolling`.
        pub(super) drag_claimed: Cell<bool>,
        pub(super) drag_last_y: Cell<f64>,
        pub(super) fling_velocity: Cell<f64>,
        pub(super) fling_last_frame: Cell<i64>,
        pub(super) fling_tick: RefCell<Option<gtk::TickCallbackId>>,
        /// The message that was jumped to, which is tinted for a moment, or 0.
        pub(super) highlighted_message_id: Cell<i64>,
        /// Counts the highlights, so that the end of an older one does not
        /// end a newer one.
        pub(super) highlight_generation: Cell<u32>,
        pub(super) viewed_message_ids: RefCell<HashSet<i64>>,
        pub(super) viewed_message_ids_changed: Cell<bool>,
        pub(super) view_messages_scheduled: Cell<bool>,
        /// Whether the chat is closed while the application is in the
        /// background, see `set_chat_open`.
        pub(super) in_background: Cell<bool>,
        pub(super) is_secret_chat: Cell<bool>,
        /// The selected messages. It lives as long as the widget, so that the
        /// recycled rows of the list view always talk to the same object.
        pub(super) selection: MessageSelection,
        pub(super) search_mode: Cell<SearchMode>,
        pub(super) search_origin: Cell<SearchOrigin>,
        /// Whether the search moved the history away from `search_origin`.
        pub(super) search_moved: Cell<bool>,
        /// Whether the chat picker of the forwarding is open. Escape then
        /// belongs to the dialog, not to the selection behind it.
        pub(super) is_picking_chat: Cell<bool>,
        /// Whether the selection was made by the Forward of one message (its
        /// menu or key) and so ends with the chat picker, whatever it gives.
        pub(super) is_forwarding_single: Cell<bool>,
        /// Whether the view is narrow, as on phones, see `narrow`.
        pub(super) narrow: Cell<bool>,
        /// Whether ghost mode is on, see `ghost_mode`.
        pub(super) ghost_mode: Cell<bool>,
        /// Whether ghost mode is on for the contact of the open chat, see
        /// `contact_ghost_mode`.
        pub(super) contact_ghost_mode: Cell<bool>,
        /// The settings, kept to follow `forum-topics-position`, `ghost-mode`
        /// and `ghost-mode-users`. They are missing in unit tests, which have
        /// no settings schema.
        pub(super) settings: OnceCell<Option<gio::Settings>>,
        #[template_child]
        pub(super) mention_corner: TemplateChild<gtk::Overlay>,
        #[template_child]
        pub(super) mention_count_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) scroll_down_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub(super) unread_count_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) top_topics_bar: TemplateChild<ui::ForumTopicsBar>,
        #[template_child]
        pub(super) side_topics_bar: TemplateChild<ui::ForumTopicsBar>,
        #[template_child]
        pub(super) header_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) search_results_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub(super) search_steps: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) search_count_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) narrow_search_bar: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) narrow_search_steps: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) content_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) chat_search: TemplateChild<ui::ChatSearch>,
        #[template_child]
        pub(super) pinned_bin: TemplateChild<adw::Bin>,
        #[template_child]
        pub(super) selection_title: TemplateChild<adw::WindowTitle>,
        #[template_child]
        pub(super) bottom_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) reply_selected_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) forward_selected_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) window_title: TemplateChild<adw::WindowTitle>,
        #[template_child]
        pub(super) title_box: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) contact_ghost_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub(super) background: TemplateChild<ui::Background>,
        #[template_child]
        pub(super) scrolled_window: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub(super) list_view: TemplateChild<gtk::ListView>,
        #[template_child]
        pub(super) chat_action_bar: TemplateChild<ui::ChatActionBar>,
        #[template_child]
        pub(super) pinned_bar: TemplateChild<ui::PinnedBar>,
        /// The last scroll position, to tell scrolls down from scrolls up.
        pub(super) last_scroll_value: Cell<f64>,
        /// Whether the newest message on screen is to be told to the pinned
        /// message bar, see `update_pinned_bar`.
        pub(super) pinned_bar_update_scheduled: Cell<bool>,
    }

    impl ChatHistory {
        /// The controllers of the hotkeys of the chat, see `hotkeys`. Before
        /// the focused widget, so that the text views do not take the keys,
        /// and only with the focus in the chat.
        fn attach_hotkeys(&self) {
            let obj = &*self.obj();
            for (widget, group) in [
                (
                    obj.upcast_ref::<gtk::Widget>().clone(),
                    hotkeys::Group::Chat,
                ),
                (
                    obj.upcast_ref::<gtk::Widget>().clone(),
                    hotkeys::Group::Selection,
                ),
                (
                    self.chat_action_bar.message_entry().upcast(),
                    hotkeys::Group::Composer,
                ),
                (self.list_view.get().upcast(), hotkeys::Group::Message),
            ] {
                hotkeys::attach(
                    &widget,
                    group,
                    true,
                    gtk::ShortcutScope::Local,
                    clone!(
                        #[weak]
                        obj,
                        #[upgrade_or]
                        false,
                        move |action, arg| obj.handle_hotkey(group, action, arg)
                    ),
                );
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ChatHistory {
        const NAME: &'static str = "PaplChatHistory";
        type Type = super::ChatHistory;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();

            klass.install_action("chat-history.view-info", None, move |widget, _, _| {
                widget.open_info_dialog();
            });
            klass.install_property_action("chat-history.ghost-contact", "contact-ghost-mode");
            klass.install_action("chat-history.scroll-down", None, move |widget, _, _| {
                widget.handle_scroll_down();
            });
            klass.install_action(
                "chat-history.scroll-to-mention",
                None,
                move |widget, _, _| {
                    widget.scroll_to_mention();
                },
            );
            klass.install_action(
                "chat-history.reply",
                Some(glib::VariantTy::INT64),
                move |widget, _, variant| {
                    let message_id = variant.and_then(|v| v.get()).unwrap();
                    widget.imp().chat_action_bar.reply_to_message_id(message_id);
                    widget.focus_composer();
                },
            );
            klass.install_action(
                "chat-history.insert-text",
                Some(glib::VariantTy::STRING),
                move |widget, _, variant| {
                    let text: String = variant.and_then(|v| v.get()).unwrap();
                    widget.imp().chat_action_bar.set_composer_text(&text);
                },
            );
            klass.install_action(
                "chat-history.edit",
                Some(glib::VariantTy::INT64),
                move |widget, _, variant| {
                    let message_id = variant.and_then(|v| v.get()).unwrap();
                    widget.imp().chat_action_bar.edit_message_id(message_id);
                    widget.focus_composer();
                },
            );
            klass.install_action(
                "chat-history.jump-to-message",
                Some(glib::VariantTy::INT64),
                move |widget, _, variant| {
                    let message_id = variant.and_then(|v| v.get()).unwrap();
                    widget.jump_to_message(message_id);
                },
            );
            klass.install_action(
                "chat-history.toggle-selection",
                Some(glib::VariantTy::INT64),
                move |widget, _, variant| {
                    let message_id = variant.and_then(|v| v.get()).unwrap();
                    widget.toggle_selection(message_id);
                },
            );
            klass.install_action(
                "chat-history.cancel-selection",
                None,
                move |widget, _, _| {
                    widget.imp().selection.clear();
                },
            );
            klass.install_action("chat-history.search", None, |widget, _, _| {
                widget.begin_search();
            });
            klass.install_action("chat-history.search-back", None, |widget, _, _| {
                widget.search_back();
            });
            klass.install_action("chat-history.search-close", None, |widget, _, _| {
                widget.close_search();
            });
            klass.install_action("chat-history.search-older", None, |widget, _, _| {
                widget.step_search(true);
            });
            klass.install_action("chat-history.search-newer", None, |widget, _, _| {
                widget.step_search(false);
            });
            klass.install_action("chat-history.reply-prev", None, |widget, _, _| {
                widget.reply_relative(-1);
            });
            klass.install_action("chat-history.reply-next", None, |widget, _, _| {
                widget.reply_relative(1);
            });
            klass.install_action("chat-history.focus-prev", None, |widget, _, _| {
                widget.focus_relative(true);
            });
            klass.install_action("chat-history.focus-next", None, |widget, _, _| {
                widget.focus_relative(false);
            });
            klass.install_action("chat-history.page-up", None, |widget, _, _| {
                widget.scroll_page(true);
            });
            klass.install_action("chat-history.page-down", None, |widget, _, _| {
                widget.scroll_page(false);
            });
            klass.install_action("chat-history.focus-history", None, |widget, _, _| {
                widget.focus_history();
            });
            klass.install_action("chat-history.focus-composer", None, |widget, _, _| {
                widget.imp().chat_action_bar.message_entry().grab_focus();
            });
            klass.install_action("chat-history.reply-selected", None, move |widget, _, _| {
                widget.reply_selected();
            });
            klass.install_action("chat-history.copy-selected", None, move |widget, _, _| {
                widget.copy_selected();
            });
            klass.install_action_async(
                "chat-history.forward-selected",
                None,
                |widget, _, _| async move {
                    widget.forward_selected().await;
                },
            );
            klass.install_action_async(
                "chat-history.forward-message",
                Some(glib::VariantTy::INT64),
                |widget, _, variant| async move {
                    if let Some(message_id) = variant.and_then(|v| v.get()) {
                        widget.forward_message(message_id).await;
                    }
                },
            );
            klass.install_action_async(
                "chat-history.save-message",
                Some(glib::VariantTy::INT64),
                |widget, _, variant| async move {
                    if let Some(message_id) = variant.and_then(|v| v.get()) {
                        widget.save_message(message_id).await;
                    }
                },
            );
            klass.install_action_async(
                "chat-history.delete-selected",
                None,
                |widget, _, _| async move {
                    widget.show_delete_selected_dialog().await;
                },
            );
            klass.install_action_async(
                "chat-history.leave-chat",
                None,
                |widget, _, _| async move {
                    widget.show_leave_chat_dialog().await;
                },
            );
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for ChatHistory {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                vec![
                    glib::ParamSpecObject::builder::<model::Chat>("chat")
                        .explicit_notify()
                        .build(),
                    glib::ParamSpecObject::builder::<model::ForumTopic>("topic")
                        .explicit_notify()
                        .build(),
                    glib::ParamSpecString::builder("topic-name")
                        .read_only()
                        .build(),
                    glib::ParamSpecBoolean::builder("sticky")
                        .read_only()
                        .build(),
                    glib::ParamSpecBoolean::builder("is-secret-chat")
                        .read_only()
                        .build(),
                    glib::ParamSpecBoolean::builder("narrow")
                        .explicit_notify()
                        .build(),
                    glib::ParamSpecBoolean::builder("ghost-mode")
                        .explicit_notify()
                        .build(),
                    glib::ParamSpecBoolean::builder("contact-ghost-mode")
                        .explicit_notify()
                        .build(),
                ]
            })
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            let obj = self.obj();

            match pspec.name() {
                "chat" => {
                    let chat = value.get().unwrap();
                    obj.set_chat(chat);
                }
                "topic" => obj.set_topic(value.get().unwrap()),
                "sticky" => obj.set_sticky(value.get().unwrap()),
                "narrow" => obj.set_narrow(value.get().unwrap()),
                "ghost-mode" => obj.set_ghost_mode(value.get().unwrap()),
                "contact-ghost-mode" => obj.set_contact_ghost_mode(value.get().unwrap()),
                _ => unimplemented!(),
            }
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            let obj = self.obj();

            match pspec.name() {
                "chat" => obj.chat().to_value(),
                "topic" => obj.topic().to_value(),
                "topic-name" => obj.topic_name().to_value(),
                "sticky" => obj.sticky().to_value(),
                "is-secret-chat" => obj.is_secret_chat().to_value(),
                "narrow" => obj.narrow().to_value(),
                "ghost-mode" => obj.ghost_mode().to_value(),
                "contact-ghost-mode" => obj.contact_ghost_mode().to_value(),
                _ => unimplemented!(),
            }
        }

        fn constructed(&self) {
            self.parent_constructed();

            let obj = self.obj();

            obj.setup_expressions();
            obj.setup_topics_bars();
            obj.setup_search();

            // Clicking or tapping the title opens the profile, as in Telegram.
            // On phones the menu is otherwise the only way to it.
            self.title_box.set_cursor_from_name(Some("pointer"));
            let title_click = gtk::GestureClick::new();
            title_click.connect_released(clone!(
                #[weak]
                obj,
                move |gesture, _, _, _| {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    obj.open_info_dialog();
                }
            ));
            self.title_box.add_controller(title_click);

            // Files dropped on the chat are sent to it, as those of the
            // attach button.
            let drop_target =
                gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
            drop_target.connect_drop(clone!(
                #[weak]
                obj,
                #[upgrade_or]
                false,
                move |_, value, _, _| {
                    let Ok(files) = value.get::<gdk::FileList>() else {
                        return false;
                    };
                    obj.imp().chat_action_bar.send_files(&files.files());
                    true
                }
            ));
            obj.add_controller(drop_target);

            // Without a selection the actions are disabled, so that the
            // Escape shortcut is not consumed and falls through.
            for action in [
                "chat-history.cancel-selection",
                "chat-history.reply-selected",
                "chat-history.copy-selected",
                "chat-history.forward-selected",
                "chat-history.delete-selected",
            ] {
                obj.action_set_enabled(action, false);
            }
            self.selection.connect_changed(clone!(
                #[weak]
                obj,
                move |_| obj.update_selection_ui()
            ));

            let shortcut_controller = gtk::ShortcutController::new();
            shortcut_controller.set_scope(gtk::ShortcutScope::Global);
            shortcut_controller.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string("Escape"),
                Some(gtk::NamedAction::new("chat-history.cancel-selection")),
            ));
            obj.add_controller(shortcut_controller);

            self.attach_hotkeys();

            // Follows the fingers on the touchscreen, see
            // `wait_for_scroll_to_settle`. A legacy controller sees the touch
            // events also after the scrolled window claimed them, and never
            // claims them itself.
            let touch_controller = gtk::EventControllerLegacy::new();
            touch_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
            touch_controller.connect_event(clone!(
                #[weak]
                obj,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, event| {
                    use gtk::gdk::EventType;

                    let imp = obj.imp();
                    let touches = &imp.active_touches;
                    match event.event_type() {
                        EventType::TouchBegin => touches.set(touches.get() + 1),
                        EventType::TouchEnd | EventType::TouchCancel => {
                            touches.set(touches.get().saturating_sub(1));
                        }
                        EventType::TouchUpdate => {}
                        _ => return glib::Propagation::Proceed,
                    }
                    imp.last_touch_time.set(glib::monotonic_time());
                    glib::Propagation::Proceed
                }
            ));
            self.scrolled_window.add_controller(touch_controller);
            obj.setup_touch_scrolling();

            // A scroll of the user, with the wheel, the touchpad or the
            // scrollbar, stops the slide to a new message, which would pull
            // the view back down on its next frame. Neither claims the event.
            let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
            wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
            wheel.connect_scroll(clone!(
                #[weak]
                obj,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, _, _| {
                    obj.stop_slide();
                    glib::Propagation::Proceed
                }
            ));
            self.scrolled_window.add_controller(wheel);
            let press = gtk::GestureClick::new();
            press.set_propagation_phase(gtk::PropagationPhase::Capture);
            press.connect_pressed(clone!(
                #[weak]
                obj,
                move |_, _, _, _| obj.stop_slide()
            ));
            self.scrolled_window.add_controller(press);

            self.pinned_bar.connect_jump(clone!(
                #[weak]
                obj,
                move |_, message_id| obj.jump_to_message(message_id)
            ));

            let adj = self.list_view.vadjustment().unwrap();
            adj.connect_value_changed(clone!(
                #[weak]
                obj,
                move |adj| {
                    obj.schedule_view_messages();
                    obj.schedule_pinned_bar_update();
                    let imp = obj.imp();
                    if adj.value() > imp.last_scroll_value.replace(adj.value())
                        && !imp.is_auto_scrolling.get()
                        && !imp.is_loading_messages.get()
                    {
                        imp.pinned_bar.scrolled_down();
                    }

                    let imp = obj.imp();
                    imp.last_scroll_time.set(glib::monotonic_time());

                    obj.follow_scroll(adj);
                    obj.load_more_if_needed();
                }
            ));

            adj.connect_upper_notify(clone!(
                #[weak]
                obj,
                move |_| {
                    obj.schedule_pinned_bar_update();
                    // The messages may no longer fill the view.
                    obj.load_more_if_needed();
                    obj.keep_at_bottom();
                }
            ));

            // The view grew (a larger window) or was laid out for the first
            // time, or the window is shown again: the messages may not fill
            // it, and without a scroll nothing else would load more.
            adj.connect_page_size_notify(clone!(
                #[weak]
                obj,
                move |_| {
                    obj.load_more_if_needed();
                    // The view got lower or higher (a reply, a composer of
                    // several lines, the on-screen keyboard, the window). The
                    // list view moves the position then, short of the bottom:
                    // that was taken for a scroll of the user, and the new
                    // messages were no longer followed.
                    obj.keep_at_bottom();
                }
            ));
            self.list_view.connect_map(clone!(
                #[weak]
                obj,
                move |_| obj.load_more_if_needed()
            ));
        }

        fn dispose(&self) {
            if let Some(chat) = self.obj().chat() {
                perform_chat_action(&chat, tdlib::functions::close_chat);
            }
            for (object, handler) in self.unread_handlers.take() {
                object.disconnect(handler);
            }
        }
    }

    impl WidgetImpl for ChatHistory {
        fn direction_changed(&self, previous_direction: gtk::TextDirection) {
            let obj = self.obj();

            if obj.direction() == previous_direction {
                return;
            }

            if let Some(menu) = self.message_menu.get() {
                menu.set_halign(if obj.direction() == gtk::TextDirection::Rtl {
                    gtk::Align::End
                } else {
                    gtk::Align::Start
                });
            }
        }
    }

    impl BinImpl for ChatHistory {}
}

glib::wrapper! {
    pub(crate) struct ChatHistory(ObjectSubclass<imp::ChatHistory>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for ChatHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatHistory {
    pub(crate) fn new() -> Self {
        glib::Object::new()
    }

    fn setup_expressions(&self) {
        let chat_expression = Self::this_expression("chat");

        // The title is the name of the topic in a forum, with the title of
        // the chat below it.
        let chat_name = expressions::chat_display_name(&chat_expression);
        let topic_name = Self::this_expression("topic-name");
        gtk::ClosureExpression::new::<String>(
            [&chat_name, &topic_name],
            glib::closure!(|_: Option<glib::Object>, chat: String, topic: String| {
                if topic.is_empty() {
                    chat
                } else {
                    topic
                }
            }),
        )
        .bind(&*self.imp().window_title, "title", Some(self));
        gtk::ClosureExpression::new::<String>(
            [&chat_name, &topic_name],
            glib::closure!(|_: Option<glib::Object>, chat: String, topic: String| {
                if topic.is_empty() {
                    String::new()
                } else {
                    chat
                }
            }),
        )
        .bind(&*self.imp().window_title, "subtitle", Some(self));
    }

    /// Handles a hotkey of the chat, see `hotkeys`.
    fn handle_hotkey(&self, group: hotkeys::Group, action: &str, arg: Option<i32>) -> bool {
        let imp = self.imp();
        if self.chat().is_none() {
            return false;
        }
        let bar = &*imp.chat_action_bar;
        let selecting = imp.selection.active();
        // The keys of the composer are not for the query, nor for a chat
        // that is behind the results.
        let in_search = match imp.search_mode.get() {
            SearchMode::Off => false,
            SearchMode::Results => true,
            SearchMode::Message => imp
                .search_entry
                .state_flags()
                .contains(gtk::StateFlags::FOCUS_WITHIN),
        };
        if in_search && group == hotkeys::Group::Chat {
            return false;
        }
        match group {
            hotkeys::Group::Selection => selecting && hotkeys::activate(self, action, arg),
            hotkeys::Group::Composer => match action {
                "chat-action-bar.edit-last" => self.edit_relative(true),
                "chat-action-bar.edit-next" => self.edit_relative(false),
                "chat-action-bar.cancel-action" => {
                    !bar.is_composing() && hotkeys::activate(bar, action, arg)
                }
                "chat-history.focus-history" => self.focus_history(),
                "chat-history.page-up" | "chat-history.page-down" => {
                    hotkeys::activate(self, action, arg)
                }
                _ => hotkeys::activate(bar, action, arg),
            },
            hotkeys::Group::Message => {
                // While selecting, the keys of the selection win, but Space
                // still selects or deselects the focused message.
                if selecting && action != "message-row.select" {
                    return false;
                }
                if action == "chat-history.focus-composer" {
                    // Escape goes back to the results first.
                    if imp.search_mode.get() != SearchMode::Off {
                        self.search_back();
                        return true;
                    }
                    return hotkeys::activate(self, action, arg);
                }
                let Some(row) = self.focused_message_row() else {
                    return false;
                };
                let Ok(message) = row.message().downcast::<model::Message>() else {
                    return false;
                };
                row.prepare_keyboard_action();
                match action {
                    "message-row.menu" => row.show_menu(),
                    "message-row.forward" => {
                        let message_id = message.id();
                        utils::spawn(clone!(
                            #[weak(rename_to = obj)]
                            self,
                            async move { obj.forward_message(message_id).await }
                        ));
                    }
                    _ => return hotkeys::activate(&row, action, arg),
                }
                true
            }
            _ if action.starts_with("chat-action-bar.") => hotkeys::activate(bar, action, arg),
            _ => hotkeys::activate(self, action, arg),
        }
    }

    /// The pinned message bar.
    pub(crate) fn pinned_bar(&self) -> ui::PinnedBar {
        self.imp().pinned_bar.get()
    }

    /// Tells the pinned message bar the newest message on screen, once the
    /// history is laid out.
    fn schedule_pinned_bar_update(&self) {
        let imp = self.imp();
        if imp.pinned_bar_update_scheduled.replace(true) {
            return;
        }
        glib::idle_add_local_once(clone!(
            #[weak(rename_to = obj)]
            self,
            move || {
                obj.imp().pinned_bar_update_scheduled.set(false);
                obj.update_pinned_bar();
            }
        ));
    }

    fn update_pinned_bar(&self) {
        // The results of a search hide the history.
        if self.imp().search_mode.get() == SearchMode::Results {
            return;
        }
        self.imp()
            .pinned_bar
            .set_bottom_message(self.newest_message_on_screen());
    }

    /// The id of the newest message on screen, if the history is laid out.
    fn newest_message_on_screen(&self) -> Option<i64> {
        let imp = self.imp();
        let viewport = &*imp.scrolled_window;
        let height = viewport.height() as f32;
        let mut bottom: Option<i64> = None;
        let mut child = imp.list_view.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            let Some(row) = widget.first_child().and_downcast::<ui::ChatHistoryRow>() else {
                continue;
            };
            let Some(bounds) = widget.compute_bounds(viewport) else {
                continue;
            };
            if bounds.y() >= height || bounds.y() + bounds.height() <= 0.0 {
                continue;
            }
            let id = row
                .item()
                .and_downcast::<model::ChatHistoryItem>()
                .and_then(|item| item.message().map(|m| m.id()));
            if let Some(id) = id {
                bottom = Some(bottom.map_or(id, |bottom| bottom.max(id)));
            }
        }
        bottom
    }

    /// The messages of the history that are shown, the oldest first, with
    /// their positions in the list.
    fn shown_messages(&self) -> Vec<(u32, model::Message)> {
        let Some(model) = self.imp().list_view.model() else {
            return Vec::new();
        };
        (0..model.n_items())
            .filter_map(|pos| {
                let item = model.item(pos).and_downcast::<model::ChatHistoryItem>()?;
                let message = item.message()?.clone();
                (!message.is_deleted()).then_some((pos, message))
            })
            .collect()
    }

    /// Replies to the message `delta` messages older (if negative) or newer
    /// than the one replied to, starting at the newest; newer than the newest
    /// ends the reply.
    fn reply_relative(&self, delta: i32) {
        let bar = &*self.imp().chat_action_bar;
        let messages = self.shown_messages();
        let current = bar.replying_to();
        let index = messages.iter().position(|(_, m)| m.id() == current);
        let target = match (index, delta < 0) {
            (Some(i), true) => i.checked_sub(1),
            (Some(i), false) => Some(i + 1).filter(|&i| i < messages.len()),
            (None, true) => messages.len().checked_sub(1),
            (None, false) => None,
        };
        match target {
            Some(i) => {
                let (pos, message) = &messages[i];
                bar.reply_to_message_id(message.id());
                self.imp()
                    .list_view
                    .scroll_to(*pos, gtk::ListScrollFlags::NONE, None);
            }
            None if index.is_some() => {
                if let Err(e) = bar.activate_action("chat-action-bar.cancel-action", None) {
                    log::warn!("Cannot end the reply: {e}");
                }
            }
            None => {}
        }
    }

    /// Edits the text message of the user before (`older`) or after the one
    /// that is edited, starting at the newest; after the newest ends the
    /// edit. Returns whether the key is taken: not while there is text to
    /// lose or a line for the cursor to move to.
    fn edit_relative(&self, older: bool) -> bool {
        let bar = self.imp().chat_action_bar.get();
        let editing = bar.editing();
        if (editing.is_none() && !older)
            || !bar.can_change_edit()
            || !bar.message_entry().is_cursor_on_edge_line(older)
        {
            return false;
        }

        let own: Vec<_> = self
            .shown_messages()
            .into_iter()
            .map(|(_, message)| message)
            .filter(|m| {
                m.is_outgoing()
                    && matches!(m.content().0, tdlib::enums::MessageContent::MessageText(_))
            })
            .collect();
        let ids: Vec<_> = own.iter().map(|m| m.id()).collect();
        let candidates: Vec<_> = edit_candidates(&ids, editing, older)
            .into_iter()
            .map(|i| own[i].clone())
            .collect();
        if candidates.is_empty() && older {
            // In an edit, the cursor would jump to the start of the text.
            return editing.is_some();
        }

        // Telegram takes no edits of old or forwarded messages, for example.
        let chat = self.chat();
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let mut target = None;
                for message in candidates {
                    message.load_properties().await;
                    if message.can_be_edited() {
                        target = Some(message.id());
                        break;
                    }
                }
                // Not in this future: an edit blocks on requests of its own.
                glib::idle_add_local_once(move || {
                    // The user went on meanwhile.
                    if obj.chat() != chat || bar.editing() != editing || !bar.can_change_edit() {
                        return;
                    }
                    match target {
                        Some(id) => {
                            bar.edit_message_id(id);
                            obj.scroll_to_shown_message(id);
                        }
                        None if !older => {
                            hotkeys::activate(&bar, "chat-action-bar.cancel-action", None);
                        }
                        None => {}
                    }
                });
            }
        ));
        true
    }

    /// Scrolls to a message of the history, if it is not in view.
    fn scroll_to_shown_message(&self, message_id: i64) {
        let position = self
            .shown_messages()
            .into_iter()
            .find_map(|(pos, m)| (m.id() == message_id).then_some(pos));
        if let Some(pos) = position {
            self.stop_slide();
            self.imp()
                .list_view
                .scroll_to(pos, gtk::ListScrollFlags::NONE, None);
        }
    }

    /// Scrolls the history by a page, as Page Up and Page Down do in it.
    fn scroll_page(&self, up: bool) {
        // As a scroll of the user, it stops the slide to a new message.
        self.stop_slide();
        let adj = self.imp().list_view.vadjustment().unwrap();
        let step = adj.page_increment();
        adj.set_value(adj.value() + if up { -step } else { step });
    }

    /// Moves the focus from the composer to the newest message.
    fn focus_history(&self) -> bool {
        match self.shown_messages().pop() {
            Some((pos, _)) => self.focus_position(pos),
            None => false,
        }
    }

    /// Moves the focus to the message before (`older`) or after the focused
    /// one. From elsewhere it goes to the newest message in view, and after
    /// the newest message back to the composer.
    fn focus_relative(&self, older: bool) {
        let messages = self.shown_messages();
        let focused = self
            .imp()
            .list_view
            .focus_child()
            .and_then(|widget| widget.first_child())
            .and_downcast::<ui::ChatHistoryRow>()
            .and_then(|row| row.item())
            .and_downcast::<model::ChatHistoryItem>()
            .and_then(|item| item.message().map(|m| m.id()));

        let index_of = |id: i64| messages.iter().position(|(_, m)| m.id() == id);
        let target = match (focused.and_then(index_of), older) {
            (Some(i), true) => i.checked_sub(1),
            (Some(i), false) if i + 1 < messages.len() => Some(i + 1),
            (Some(_), false) => {
                self.imp().chat_action_bar.message_entry().grab_focus();
                None
            }
            (None, true) => self
                .newest_message_on_screen()
                .and_then(index_of)
                .or(messages.len().checked_sub(1)),
            (None, false) => None,
        };
        if let Some(i) = target {
            self.stop_slide();
            self.focus_position(messages[i].0);
        }
    }

    /// Moves the focus to the row at `pos` of the history.
    fn focus_position(&self, pos: u32) -> bool {
        let list_view = &*self.imp().list_view;
        list_view.scroll_to(pos, gtk::ListScrollFlags::FOCUS, None);

        // The row is often shown already, and then the list view does not
        // move the focus to it.
        let item = list_view.model().and_then(|model| model.item(pos));
        let mut child = list_view.first_child();
        while let Some(widget) = child {
            let row = widget.first_child().and_downcast::<ui::ChatHistoryRow>();
            if item.is_some() && row.and_then(|row| row.item()) == item {
                let focused = widget.grab_focus();
                log::debug!("Focus on the message at {pos}: {focused}");
                return focused;
            }
            child = widget.next_sibling();
        }
        true
    }

    /// The id of the message that has the focus, for the automation.
    pub(crate) fn focused_message_id(&self) -> Option<i64> {
        let message = self.focused_message_row()?.message();
        Some(message.downcast::<model::Message>().ok()?.id())
    }

    /// The message row of the history that has the focus.
    fn focused_message_row(&self) -> Option<ui::MessageRow> {
        let item_widget = self.imp().list_view.focus_child()?;
        let row = item_widget
            .first_child()
            .and_downcast::<ui::ChatHistoryRow>()?;
        row.child().and_downcast::<ui::MessageRow>()
    }

    pub(crate) fn selection(&self) -> &MessageSelection {
        &self.imp().selection
    }

    /// Selects or deselects the message, a whole media album if it is one.
    fn toggle_selection(&self, message_id: i64) {
        let Some(message) = self.chat().and_then(|chat| chat.message(message_id)) else {
            return;
        };

        let ids = match message.media_album() {
            Some(album) if album.len() >= 2 => album.messages().iter().map(|m| m.id()).collect(),
            _ => vec![message_id],
        };
        self.imp().selection.toggle(&ids);
    }

    /// Shows the selection header and action bar while messages are selected.
    /// Shows the header, the content and the bottom bar of the selection, of
    /// the search or of the plain history.
    fn update_panes(&self) {
        let imp = self.imp();
        let selecting = imp.selection.active();
        let mode = imp.search_mode.get();
        let results = mode == SearchMode::Results;

        imp.header_stack
            .set_visible_child_name(match (selecting, mode) {
                (true, _) => "selection",
                (false, SearchMode::Off) => "normal",
                (false, _) => "search",
            });
        imp.content_stack
            .set_visible_child_name(if results { "search" } else { "history" });
        imp.bottom_stack
            .set_visible_child_name(if selecting { "selection" } else { "composer" });
        // They belong to the history.
        imp.bottom_stack.set_visible(!results);
        imp.pinned_bin.set_visible(!results);
    }

    fn setup_search(&self) {
        let imp = self.imp();

        imp.search_entry.connect_search_changed(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| {
                obj.apply_search_query();
            }
        ));

        // Before the entry, which would move its cursor or clear itself.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(clone!(
            #[weak(rename_to = obj)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                let plain = !modifiers.intersects(
                    gdk::ModifierType::CONTROL_MASK
                        | gdk::ModifierType::ALT_MASK
                        | gdk::ModifierType::SHIFT_MASK,
                );
                if plain && obj.handle_search_key(key) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        ));
        imp.search_entry.add_controller(keys);

        // Escape with the focus elsewhere in the chat, when nothing in it
        // (a reply, the selection) took the key.
        let escape = gtk::EventControllerKey::new();
        escape.connect_key_pressed(clone!(
            #[weak(rename_to = obj)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                let imp = obj.imp();
                if key != gdk::Key::Escape
                    || imp.search_mode.get() == SearchMode::Off
                    || imp.selection.active()
                {
                    return glib::Propagation::Proceed;
                }
                obj.search_back();
                glib::Propagation::Stop
            }
        ));
        self.add_controller(escape);

        imp.chat_search.connect_changed(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| obj.update_search_header()
        ));
        imp.chat_search.connect_activated(clone!(
            #[weak(rename_to = obj)]
            self,
            move |search, position| {
                search.select(position);
                obj.show_search_result();
            }
        ));
    }

    /// Searches in the chat, or in the topic that is shown: a query takes the
    /// place of the title, and its results the one of the history. During a
    /// search the query is focused again. Returns whether there is a chat to
    /// search in.
    pub(crate) fn begin_search(&self) -> bool {
        let imp = self.imp();
        let Some(chat) = self.chat() else {
            return false;
        };
        let topic = self.topic();
        // The messages of a forum are only shown in their topics.
        if topic.is_none() && chat.is_forum() {
            return false;
        }

        imp.selection.clear();
        if imp.search_mode.get() == SearchMode::Off {
            imp.search_moved.set(false);
            imp.search_origin
                .set(match self.newest_message_on_screen() {
                    Some(id) if !self.sticky() && !imp.is_filling.get() => {
                        SearchOrigin::Message(id)
                    }
                    _ => SearchOrigin::Newest,
                });
            imp.chat_search.start(&chat, topic.as_ref());
            imp.search_entry.set_text("");
            self.set_search_mode(SearchMode::Results);
        }
        imp.search_entry.grab_focus();
        imp.search_entry.select_region(0, -1);
        true
    }

    fn set_search_mode(&self, mode: SearchMode) {
        self.imp().search_mode.set(mode);
        self.update_panes();
        self.update_search_header();
    }

    fn update_search_header(&self) {
        let imp = self.imp();
        let in_message = imp.search_mode.get() == SearchMode::Message;
        let search = &*imp.chat_search;

        let count = if in_message {
            search.position_text()
        } else {
            search.count_text()
        };
        // Beside the query, or below it when the view is narrow.
        let narrow = self.narrow();
        imp.search_results_button.set_visible(in_message && !narrow);
        imp.search_steps.set_visible(in_message && !narrow);
        imp.search_count_label.set_visible(!narrow);
        imp.search_count_label.set_label(&count);
        imp.narrow_search_steps.set_visible(in_message);
        imp.narrow_search_bar.set_visible(
            narrow && imp.search_mode.get() != SearchMode::Off && (in_message || !count.is_empty()),
        );
        self.action_set_enabled(
            "chat-history.search-older",
            in_message && search.has_older(),
        );
        self.action_set_enabled(
            "chat-history.search-newer",
            in_message && search.has_newer(),
        );
    }

    /// Shows the results of the query, if it is another one than theirs.
    /// Returns whether it is.
    fn apply_search_query(&self) -> bool {
        let imp = self.imp();
        let query = imp.search_entry.text();
        if imp.search_mode.get() == SearchMode::Off || imp.chat_search.query() == query.trim() {
            return false;
        }
        self.set_search_mode(SearchMode::Results);
        imp.chat_search.set_query(&query);
        true
    }

    /// Handles a key typed into the query. Returns whether it did.
    fn handle_search_key(&self, key: gdk::Key) -> bool {
        let imp = self.imp();
        let in_message = imp.search_mode.get() == SearchMode::Message;
        match key {
            gdk::Key::Escape => self.search_back(),
            // The results of the query as it is typed now come first.
            gdk::Key::Return | gdk::Key::KP_Enter => {
                if self.apply_search_query() {
                } else if in_message {
                    self.step_search(true);
                } else {
                    self.show_search_result();
                }
            }
            gdk::Key::Up | gdk::Key::KP_Up if in_message => self.step_search(true),
            gdk::Key::Down | gdk::Key::KP_Down if in_message => self.step_search(false),
            // The older results are below in the list.
            gdk::Key::Up | gdk::Key::KP_Up => self.step_search(false),
            gdk::Key::Down | gdk::Key::KP_Down => self.step_search(true),
            _ => return false,
        }
        true
    }

    /// Goes to the next older or newer result: in the list, or in the history
    /// when it shows one.
    fn step_search(&self, older: bool) {
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let imp = obj.imp();
                let mode = imp.search_mode.get();
                if imp.chat_search.step(older).await
                    && mode == SearchMode::Message
                    && imp.search_mode.get() == mode
                {
                    obj.show_search_result();
                }
            }
        ));
    }

    /// Shows the selected result in the history.
    fn show_search_result(&self) {
        let imp = self.imp();
        let Some((_, message)) = imp.chat_search.selected() else {
            return;
        };
        let focus_in_results = imp
            .chat_search
            .state_flags()
            .contains(gtk::StateFlags::FOCUS_WITHIN);

        imp.search_moved.set(true);
        self.set_search_mode(SearchMode::Message);
        // The arrows go on from the query. Not on a phone, whose keyboard
        // would cover the message.
        if focus_in_results && !self.narrow() {
            imp.search_entry.grab_focus();
            imp.search_entry.set_position(-1);
        }
        self.jump_to_message(message.id());
    }

    /// Goes from the message to the results, and from them out of the search.
    fn search_back(&self) {
        let imp = self.imp();
        match imp.search_mode.get() {
            SearchMode::Off => {}
            SearchMode::Results => self.close_search(),
            SearchMode::Message => {
                self.set_search_mode(SearchMode::Results);
                if let Some((position, _)) = imp.chat_search.selected() {
                    imp.chat_search.select(position);
                }
                if !self.narrow() {
                    imp.search_entry.grab_focus();
                    imp.search_entry.set_position(-1);
                }
            }
        }
    }

    /// Closes the search as the user asks for it: the history stays at the
    /// result it shows, or goes back to where it was before the search.
    fn close_search(&self) {
        let imp = self.imp();
        let mode = imp.search_mode.get();
        if mode == SearchMode::Off {
            return;
        }
        let go_back = mode == SearchMode::Results && imp.search_moved.get();
        self.end_search();
        if go_back {
            match imp.search_origin.get() {
                SearchOrigin::Newest => self.go_to_newest(),
                SearchOrigin::Message(id) => self.show_message(id, false),
            }
        }
        self.focus_composer();
    }

    /// Ends the search, if there is one, and shows the history as it is.
    pub(crate) fn end_search(&self) {
        let imp = self.imp();
        if imp.search_mode.get() == SearchMode::Off {
            return;
        }
        self.set_search_mode(SearchMode::Off);
        imp.chat_search.reset();
    }

    /// Types `query` into the search in the chat, for the automation.
    pub(crate) fn auto_search(&self, query: &str) {
        self.imp().search_entry.set_text(query);
        self.apply_search_query();
    }

    /// Presses a key in the query of the search, for the automation.
    pub(crate) fn auto_search_key(&self, key: gdk::Key) -> bool {
        self.handle_search_key(key)
    }

    /// The state of the search for the automation: the mode, the query, the
    /// count that is shown and the id of the selected message; and the
    /// results.
    pub(crate) fn auto_search_state(&self) -> (String, Vec<(i64, String, String)>) {
        let imp = self.imp();
        let state = format!(
            "{:?}\t{}\t{}\t{}",
            imp.search_mode.get(),
            imp.chat_search.query(),
            imp.search_count_label.label(),
            imp.chat_search.selected().map_or(0, |(_, m)| m.id()),
        );
        (state, imp.chat_search.results())
    }

    fn update_selection_ui(&self) {
        let imp = self.imp();
        let n = imp.selection.n_selected();
        let active = imp.selection.active();

        self.update_panes();
        imp.selection_title.set_title(&ngettext_f(
            "{n} selected",
            "{n} selected",
            n,
            &[("n", &n.to_string())],
        ));

        // Replying is possible to one message, in a chat that can be written to.
        let can_reply = n == 1
            && imp.selection.messages().first().is_some_and(|message| {
                super::message_row::can_send_messages_in_chat(&message.chat_())
            });
        imp.reply_selected_button.set_visible(n == 1);
        self.action_set_enabled("chat-history.reply-selected", can_reply);

        self.action_set_enabled(
            "chat-history.cancel-selection",
            active && !imp.is_picking_chat.get(),
        );
        self.action_set_enabled("chat-history.copy-selected", active);
        self.action_set_enabled("chat-history.forward-selected", active);
        self.action_set_enabled("chat-history.delete-selected", active);
    }

    /// Replies to the message with a quote of its text.
    pub(crate) fn reply_with_quote(&self, id: MessageId, quote: tdlib::types::InputTextQuote) {
        let imp = self.imp();
        imp.chat_action_bar.reply_with_quote(id, quote);
        // While selecting, the composer is hidden.
        if imp.selection.active() {
            imp.selection.clear();
        }
        self.focus_composer();
    }

    fn reply_selected(&self) {
        let ids = self.imp().selection.ids();
        if let [id] = ids[..] {
            self.activate_action("chat-history.reply", Some(&id.to_variant()))
                .unwrap();
            self.imp().selection.clear();
        }
    }

    /// Puts the selected messages on the clipboard, Telegram-style, and leaves
    /// the selection mode. Returns the copied text.
    pub(crate) fn copy_selected(&self) -> String {
        // The selected part of the text of a single message wins over the
        // whole text
        let selected_part = selected_text_in(self.upcast_ref());
        let text = selected_part
            .unwrap_or_else(|| message_selection::copy_text_of(&self.imp().selection.messages()));

        if !text.is_empty() {
            self.clipboard().set_text(&text);
            if self.ancestor(adw::ToastOverlay::static_type()).is_some() {
                utils::show_toast(self, gettext("Copied to clipboard"));
            }
        }
        self.imp().selection.clear();

        text
    }

    /// Asks for the chat to forward one message to (a whole media album if it
    /// is one), as the menu and the key of a message do. The message is
    /// selected while the chat is picked, and the selection ends with the
    /// picker.
    pub(crate) async fn forward_message(&self, message_id: i64) {
        let imp = self.imp();
        if imp.selection.active() || imp.is_picking_chat.get() {
            return;
        }
        self.toggle_selection(message_id);
        if !imp.selection.active() {
            return;
        }
        imp.is_forwarding_single.set(true);
        self.forward_selected().await;
    }

    /// Forwards one message (a whole media album if it is one) to the Saved
    /// Messages, without the chat picker and without selecting it.
    pub(crate) async fn save_message(&self, message_id: i64) {
        let Some(chat) = self.chat() else {
            return;
        };
        let Some(message) = chat.message(message_id) else {
            return;
        };
        let messages = match message.media_album() {
            Some(album) if album.len() >= 2 => album.messages(),
            _ => vec![message],
        };

        // Whether a message can be forwarded is only known after TDLib was
        // asked, which is normally done lazily.
        futures::future::join_all(messages.iter().map(|m| m.load_properties())).await;
        self.save_messages(&chat, &messages).await;
    }

    /// Forwards the messages of the chat, whose properties are loaded, to
    /// the Saved Messages and tells how it went.
    async fn save_messages(&self, chat: &model::Chat, messages: &[model::Message]) {
        let toast = if !messages.iter().all(|m| m.can_be_forwarded()) {
            gettext("This message can't be forwarded")
        } else {
            let ids = messages.iter().map(|m| m.id()).collect();
            let saved = match chat.session_().saved_messages_chat().await {
                Ok(target) => target.forward_messages(chat, ids).await,
                Err(e) => Err(e),
            };
            match saved {
                Ok(()) => gettext("Saved to Saved Messages"),
                Err(e) => {
                    log::warn!("Error saving a message to the Saved Messages: {e:?}");
                    gettext("Could not forward the messages")
                }
            }
        };
        if self.ancestor(adw::ToastOverlay::static_type()).is_some() {
            utils::show_toast(self, toast);
        }
    }

    /// Asks for the chat to forward the selected messages to.
    async fn forward_selected(&self) {
        let imp = self.imp();
        let messages = imp.selection.messages();
        let Some(chat) = self.chat() else {
            return;
        };
        if messages.is_empty() || imp.is_picking_chat.get() {
            return;
        }

        // The action is not disabled while it awaits, so a second activation
        // must find the guard set already. It also takes Escape and Cancel
        // away, which would leave the mode behind a dialog.
        imp.is_picking_chat.set(true);
        self.update_selection_ui();

        // The selection and the chat can change while TDLib is asked, so the
        // picker and the forwarding use this snapshot only.
        let ids: Vec<i64> = messages.iter().map(|m| m.id()).collect();

        // Whether a message can be forwarded is only known after TDLib was
        // asked, which is normally done lazily.
        futures::future::join_all(messages.iter().map(|m| m.load_properties())).await;

        self.offer_forwarding(chat, messages, ids);
    }

    /// Opens the chat picker if the selection is still what was asked about
    /// and all of it can be forwarded. `is_picking_chat` is set by the caller
    /// and reset here unless the picker opens.
    fn offer_forwarding(&self, chat: model::Chat, messages: Vec<model::Message>, ids: Vec<i64>) {
        let imp = self.imp();
        let unchanged = self.chat().as_ref() == Some(&chat) && imp.selection.message_ids() == ids;
        if !unchanged || !messages.iter().all(|m| m.can_be_forwarded()) {
            imp.is_picking_chat.set(false);
            let single = imp.is_forwarding_single.take();
            if single && unchanged {
                imp.selection.clear();
            }
            self.update_selection_ui();
            if unchanged && self.ancestor(adw::ToastOverlay::static_type()).is_some() {
                utils::show_toast(
                    self,
                    if single {
                        gettext("This message can't be forwarded")
                    } else {
                        gettext("Some of these messages can't be forwarded")
                    },
                );
            }
            return;
        }

        let dialog = ui::ChatPickerDialog::new(&chat.session_());
        let offered_ids = ids.clone();
        dialog.connect_chat_picked(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, target| {
                let (chat, ids) = (chat.clone(), ids.clone());
                utils::spawn(async move { obj.forward_to(&target, &chat, ids).await });
            }
        ));
        dialog.connect_closed(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| {
                let imp = obj.imp();
                imp.is_picking_chat.set(false);
                // A picked chat is sent the ids, not the selection.
                if imp.is_forwarding_single.take() && imp.selection.message_ids() == offered_ids {
                    imp.selection.clear();
                }
                obj.update_selection_ui();
            }
        ));

        dialog.present(Some(self));
    }

    /// Forwards the selected messages to the chat and leaves the selection
    /// mode. The selection stays if TDLib refuses.
    pub(crate) async fn forward_selected_to(&self, target: &model::Chat) {
        let Some(chat) = self.chat() else {
            return;
        };
        let ids = self.imp().selection.message_ids();
        self.forward_to(target, &chat, ids).await;
    }

    async fn forward_to(&self, target: &model::Chat, chat: &model::Chat, ids: Vec<i64>) {
        if ids.is_empty() {
            return;
        }

        let toast = match target.forward_messages(chat, ids.clone()).await {
            Ok(()) => {
                // Another chat has its own selection by now
                if self.chat().as_ref() == Some(chat) {
                    self.imp().selection.clear();
                }
                gettext_f(
                    "Forwarded to {chat}",
                    &[("chat", &expressions::chat_display_name_of(target))],
                )
            }
            Err(e) => {
                log::warn!("Error forwarding messages: {e:?}");
                gettext("Could not forward the messages")
            }
        };
        if self.ancestor(adw::ToastOverlay::static_type()).is_some() {
            utils::show_toast(self, toast);
        }
    }

    /// Whether all selected messages can be deleted for the user only, and
    /// whether they can be deleted for everyone.
    pub(crate) async fn delete_options(&self) -> (bool, bool) {
        Self::options_for(&self.imp().selection.messages()).await
    }

    async fn options_for(messages: &[model::Message]) -> (bool, bool) {
        // Whether a message can be deleted for everyone is only known after
        // TDLib was asked, which is normally done lazily.
        futures::future::join_all(messages.iter().map(|m| m.load_properties())).await;

        (
            messages.iter().all(|m| m.can_be_deleted_only_for_self()),
            messages.iter().all(|m| m.can_be_deleted_for_all_users()),
        )
    }

    /// The title of the selection header, for the automation bridge.
    pub(crate) fn selection_title_text(&self) -> String {
        self.imp().selection_title.title().to_string()
    }

    /// The name of the page shown instead of the message list's bottom bar.
    pub(crate) fn bottom_page(&self) -> Option<String> {
        self.imp()
            .bottom_stack
            .visible_child_name()
            .map(|name| name.to_string())
    }

    async fn show_delete_selected_dialog(&self) {
        if self.imp().selection.n_selected() == 0 {
            return;
        }
        // The selection can change while the properties load or the dialog is
        // open, so the dialog describes and deletes this snapshot only.
        let messages = self.imp().selection.messages();
        let ids: Vec<i64> = messages.iter().map(|m| m.id()).collect();
        let n = ids.len() as u32;
        let (for_me, for_all) = Self::options_for(&messages).await;

        let Some(window) = self.parent_window() else {
            return;
        };
        if !for_me && !for_all {
            if self.ancestor(adw::ToastOverlay::static_type()).is_some() {
                utils::show_toast(self, gettext("These messages can't be deleted"));
            }
            return;
        }

        let dialog = adw::AlertDialog::builder()
            .heading(ngettext_f(
                "Delete {n} message?",
                "Delete {n} messages?",
                n,
                &[("n", &n.to_string())],
            ))
            .build();
        dialog.add_response("cancel", &gettext("_Cancel"));
        for response in delete_responses(for_me, for_all) {
            let label = match response {
                "me" => gettext("Delete for _Me"),
                _ => gettext("Delete for Ever_yone"),
            };
            dialog.add_response(response, &label);
            dialog.set_response_appearance(response, adw::ResponseAppearance::Destructive);
        }
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");

        let response = dialog.choose_future(Some(&window)).await;
        self.delete_after_response(&response, &ids);
    }

    /// Deletes the snapshot of the selection that the dialog asked about, as
    /// the response says.
    fn delete_after_response(&self, response: &str, ids: &[i64]) {
        let Some(revoke) = revoke_of_response(response) else {
            return;
        };
        if self.imp().selection.message_ids() != ids {
            // The options above may not hold for the current selection
            return;
        }
        self.delete_selected(revoke);
    }

    /// Deletes the selected messages with one request and leaves the
    /// selection mode.
    pub(crate) fn delete_selected(&self, revoke: bool) {
        let selection = &self.imp().selection;
        // Ids of messages that are gone are not worth a request, and the
        // options that were checked covered only the messages that are known.
        let ids = selection.message_ids();
        selection.clear();

        let Some(chat) = self.chat() else {
            return;
        };
        if ids.is_empty() {
            return;
        }

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                if let Err(e) = chat.delete_messages(ids, revoke).await {
                    log::warn!("Error deleting messages (revoke = {revoke}): {e:?}");
                    if obj.ancestor(adw::ToastOverlay::static_type()).is_some() {
                        utils::show_toast(&obj, gettext("Couldn't delete the messages"));
                    }
                }
            }
        ));
    }

    fn open_info_dialog(&self) {
        if let Some(chat) = self.chat() {
            self.open_profile(&chat);
        }
    }

    /// Shows the profile of `chat`, e.g. of the open chat or of the sender
    /// of a message in it.
    pub(crate) fn open_profile(&self, chat: &model::Chat) {
        let dialog = ui::ChatInfoWindow::new(chat);
        // The Message button would open the chat that is open already.
        dialog.set_shows_message_button(self.chat().as_ref() != Some(chat));
        // The chat of a user opens in place of the profiles, e.g. of the
        // user over that of their group.
        dialog.connect_open_chat(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, chat| {
                if let Some(session) = obj
                    .ancestor(ui::Session::static_type())
                    .and_downcast::<ui::Session>()
                {
                    session.open_chat(chat.id());
                }
                obj.close_profiles();
            }
        ));
        // E.g. a member of a group opens over the profile of the group.
        dialog.connect_open_profile(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, chat| obj.open_profile(&chat)
        ));
        // A basic group made public is a new supergroup chat.
        dialog.connect_chat_upgraded(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, chat| {
                if let Some(session) = obj
                    .ancestor(ui::Session::static_type())
                    .and_downcast::<ui::Session>()
                {
                    session.open_chat(chat.id());
                }
                obj.open_profile(&chat);
            }
        ));
        // A shared media, file or link activated in the profile is shown in
        // the history while its chat is the open one. The profile of another
        // chat, e.g. of a sender, opens that chat instead.
        dialog.connect_jump_to_message(clone!(
            #[weak(rename_to = obj)]
            self,
            move |dialog, message_id| {
                let Some(chat) = dialog.chat() else {
                    return;
                };
                if obj.chat().as_ref() == Some(chat) {
                    obj.jump_to_message(message_id);
                } else if let Some(session) = obj
                    .ancestor(ui::Session::static_type())
                    .and_downcast::<ui::Session>()
                {
                    session.open_chat(chat.id());
                }
            }
        ));
        dialog.present(Some(self));
    }

    /// Closes the profiles shown over the window, e.g. that of a member over
    /// that of their group.
    fn close_profiles(&self) {
        let Some(root) = self.root() else {
            return;
        };
        let mut widgets = vec![root.upcast::<gtk::Widget>()];
        while let Some(widget) = widgets.pop() {
            match widget.downcast::<ui::ChatInfoWindow>() {
                Ok(dialog) => {
                    dialog.close();
                }
                Err(widget) => {
                    let mut child = widget.first_child();
                    while let Some(c) = child {
                        child = c.next_sibling();
                        widgets.push(c);
                    }
                }
            }
        }
    }

    async fn show_leave_chat_dialog(&self) {
        if let Some(chat) = self.chat() {
            let dialog = adw::AlertDialog::new(
                Some(&gettext("Leave chat?")),
                Some(&gettext("Do you want to leave this chat?")),
            );
            dialog.add_responses(&[("no", &gettext("_No")), ("yes", &gettext("_Yes"))]);
            dialog.set_default_response(Some("no"));
            dialog.set_close_response("no");
            dialog.set_response_appearance("yes", adw::ResponseAppearance::Destructive);

            if dialog
                .choose_future(Some(&self.parent_window().unwrap()))
                .await
                == "yes"
            {
                match tdlib::functions::leave_chat(chat.id(), chat.session_().client_().id()).await
                {
                    Ok(_) => {
                        // Unselect recently left chat
                        utils::ancestor::<_, ui::Sidebar>(self)
                            .set_selected_chat(Option::<model::Chat>::None);
                    }
                    Err(e) => log::warn!("Failed to leave chat: {:?}", e),
                }
            }
        }
    }

    fn parent_window(&self) -> Option<gtk::Window> {
        self.root()?.downcast().ok()
    }

    fn request_sponsored_message(&self, chat: &model::Chat, list: &gio::ListStore) {
        utils::spawn(clone!(
            #[weak]
            chat,
            #[weak]
            list,
            async move {
                match model::SponsoredMessage::request(&chat).await {
                    Ok(sponsored_message) => {
                        if let Some(sponsored_message) = sponsored_message {
                            list.append(&sponsored_message);
                        }
                    }
                    Err(e) => {
                        if e.code != 404 {
                            log::warn!("Failed to request a SponsoredMessage: {:?}", e);
                        }
                    }
                }
            }
        ));
    }

    pub(crate) fn add_to_viewed_message_ids(&self, message_id: i64) {
        let imp = self.imp();
        if imp.viewed_message_ids.borrow_mut().insert(message_id) {
            imp.viewed_message_ids_changed.set(true);
        }
    }

    pub(crate) fn remove_from_viewed_message_ids(&self, message_id: i64) {
        let imp = self.imp();
        if imp.viewed_message_ids.borrow_mut().remove(&message_id) {
            imp.viewed_message_ids_changed.set(true);
        }
    }

    pub(crate) fn message_menu(&self) -> &gtk::PopoverMenu {
        self.imp().message_menu.get_or_init(|| {
            let menu = gtk::Builder::from_resource(
                "/app/drey/paper-plane/ui/session/content/message_menu.ui",
            )
            .object::<gtk::PopoverMenu>("menu")
            .unwrap();

            menu.set_halign(if self.direction() == gtk::TextDirection::Rtl {
                gtk::Align::End
            } else {
                gtk::Align::Start
            });

            let quick_reactions = ui::QuickReactions::default();
            assert!(menu.add_child(&quick_reactions, "reactions"));
            self.imp().quick_reactions.set(quick_reactions).unwrap();

            menu
        })
    }

    /// The row of reactions at the top of the message menu.
    pub(crate) fn quick_reactions(&self) -> &ui::QuickReactions {
        self.message_menu();
        self.imp().quick_reactions.get().unwrap()
    }

    pub(crate) fn handle_paste_action(&self) {
        self.imp().chat_action_bar.handle_paste_action();
    }

    pub(crate) fn chat(&self) -> Option<model::Chat> {
        self.imp().chat.upgrade()
    }

    /// Puts the cursor into the composer, once the chat is shown.
    pub(crate) fn focus_composer(&self) {
        glib::idle_add_local_once(clone!(
            #[weak(rename_to = obj)]
            self,
            move || obj.imp().chat_action_bar.focus_composer()
        ));
    }

    /// Opens or closes the chat in TDLib. While a chat is opened in TDLib,
    /// no notifications are created for it.
    pub(crate) fn set_chat_open(&self, open: bool) {
        self.imp().in_background.set(!open);
        if let Some(chat) = self.chat() {
            if open {
                perform_chat_action(&chat, tdlib::functions::open_chat);
                // The messages that came in the meantime are seen now.
                self.schedule_view_messages();
            } else {
                perform_chat_action(&chat, tdlib::functions::close_chat);
            }
        }
    }

    pub(crate) fn set_chat(&self, chat: Option<&model::Chat>) {
        let old_chat = self.chat();
        if chat == old_chat.as_ref() {
            return;
        }

        let imp = self.imp();

        // A selection belongs to one chat, and so does a search.
        imp.selection.set_chat(chat);
        self.end_search();

        if let Some(chat) = old_chat {
            chat.disconnect(imp.chat_handler.replace(None).unwrap());
            perform_chat_action(chat.as_ref(), tdlib::functions::close_chat);
        }

        // A topic belongs to one chat.
        self.replace_topic(None);

        if let Some(chat) = chat {
            self.set_is_secret_chat(matches!(chat.chat_type(), model::ChatType::Secret(_)));

            log::debug!(
                "Opening chat {} (unread_count = {}, anchor = {})",
                chat.id(),
                chat.unread_count(),
                if chat.unread_count() > 0 {
                    chat.last_read_inbox_message_id()
                } else {
                    0
                },
            );
            self.action_set_enabled(
                "chat-history.leave-chat",
                match chat.chat_type() {
                    model::ChatType::BasicGroup(data) => {
                        data.status().0 != tdlib::enums::ChatMemberStatus::Left
                    }
                    model::ChatType::Supergroup(data) => {
                        data.status().0 != tdlib::enums::ChatMemberStatus::Left
                    }
                    _ => false,
                },
            );

            let handler = chat.connect_new_message(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_, msg| {
                    if msg.is_outgoing() {
                        obj.imp().background.animate();
                    }
                    // A message the user is sending from here is revealed,
                    // even if the view was scrolled up, as in the official
                    // clients (Yacha's 637fadfa in the modernization branch).
                    if msg.is_outgoing() && msg.sending_state().is_some() {
                        let at_newest = obj
                            .imp()
                            .model
                            .borrow()
                            .as_ref()
                            .is_none_or(|model| model.at_newest());
                        if at_newest {
                            obj.set_sticky(true);
                            obj.slide_down();
                        } else {
                            // The newest messages are not loaded (the chat was
                            // opened at its unread messages or at an old one),
                            // so the sent message would wait out of sight:
                            // show the newest messages instead.
                            obj.go_to_newest();
                        }
                    } else if obj.sticky() {
                        // At the bottom, a new message slides in as well.
                        obj.slide_down();
                    }
                }
            ));
            imp.chat_handler.replace(Some(handler));

            perform_chat_action(chat, tdlib::functions::open_chat);
        }

        imp.chat.set(chat);
        self.update_contact_ghost_mode();
        self.follow_unread_counts();

        if let Some(chat) = chat {
            self.open_history(chat);
        }

        self.notify("chat");
    }

    /// The forum topic whose messages are shown, if any.
    pub(crate) fn topic(&self) -> Option<model::ForumTopic> {
        self.imp().topic.borrow().clone()
    }

    /// The name of the forum topic whose messages are shown, or an empty
    /// string.
    pub(crate) fn topic_name(&self) -> String {
        self.topic().map(|topic| topic.name()).unwrap_or_default()
    }

    /// Shows the messages of the forum topic `topic` of the chat, or all its
    /// messages with `None`. A forum shows no messages without a topic.
    pub(crate) fn set_topic(&self, topic: Option<&model::ForumTopic>) {
        if self.topic().as_ref() == topic {
            return;
        }
        if topic.is_some_and(|topic| topic.chat() != self.chat()) {
            log::warn!("Ignoring a forum topic of another chat");
            return;
        }

        // A search belongs to one topic.
        self.end_search();
        self.replace_topic(topic);

        if let Some(chat) = self.chat() {
            // A selection belongs to the messages that are shown.
            self.imp().selection.clear();
            self.open_history(&chat);
        }
    }

    /// Whether the view is narrow: the topics of a forum are then shown as
    /// icons at the top, see `update_topics_bars`.
    pub(crate) fn narrow(&self) -> bool {
        self.imp().narrow.get()
    }

    pub(crate) fn set_narrow(&self, narrow: bool) {
        if self.narrow() == narrow {
            return;
        }
        self.imp().narrow.set(narrow);
        self.update_topics_bars();
        self.update_search_header();
        self.update_contact_ghost_button();
        self.notify("narrow");
    }

    fn setup_topics_bars(&self) {
        let imp = self.imp();

        for bar in [&*imp.top_topics_bar, &*imp.side_topics_bar] {
            bar.connect_topic_activated(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_, topic| obj.set_topic(Some(topic))
            ));
        }

        let settings = imp.settings.get_or_init(|| {
            gio::SettingsSchemaSource::default()
                .and_then(|source| source.lookup(crate::config::APP_ID, true))
                .map(|_| gio::Settings::new(crate::config::APP_ID))
        });
        if let Some(settings) = settings {
            // Ghost mode follows the setting, which the toggle and the
            // hotkey of `app.ghost-mode` change.
            settings
                .bind("ghost-mode", self, "ghost-mode")
                .get()
                .build();
            settings.connect_changed(
                Some("ghost-mode-users"),
                clone!(
                    #[weak(rename_to = obj)]
                    self,
                    move |_, _| obj.update_contact_ghost_mode()
                ),
            );
            settings.connect_changed(
                Some("forum-topics-position"),
                clone!(
                    #[weak(rename_to = obj)]
                    self,
                    move |_, _| obj.update_topics_bars()
                ),
            );
        }

        self.connect_notify_local(Some("topic"), |obj, _| obj.update_topics_bars());
    }

    /// Whether ghost mode is on for all chats: the `ghost-mode` setting, off
    /// without a settings schema (unit tests).
    pub(crate) fn ghost_mode(&self) -> bool {
        self.imp().ghost_mode.get()
    }

    /// Turns ghost mode on or off for all chats: viewed messages are then not
    /// reported, and the background shows ghosts, so that the mode is seen.
    pub(crate) fn set_ghost_mode(&self, ghost_mode: bool) {
        let imp = self.imp();
        if imp.ghost_mode.replace(ghost_mode) == ghost_mode {
            return;
        }
        self.update_ghost_background();
        self.notify("ghost-mode");
    }

    /// Whether ghost mode is on for the contact of the open chat, whatever
    /// `ghost_mode` is: the user is in the `ghost-mode-users` setting.
    pub(crate) fn contact_ghost_mode(&self) -> bool {
        self.imp().contact_ghost_mode.get()
    }

    /// Turns ghost mode on or off for the contact of the open chat, and keeps
    /// it in the settings. Does nothing in a chat without a contact.
    pub(crate) fn set_contact_ghost_mode(&self, ghost_mode: bool) {
        let Some(user_id) = self.ghost_contact_id() else {
            return;
        };
        self.apply_contact_ghost_mode(ghost_mode);

        if let Some(settings) = self.imp().settings.get().and_then(Option::as_ref) {
            let users = with_ghost_user(ghost_users(settings), user_id, ghost_mode);
            if let Err(e) = settings.set_value("ghost-mode-users", &users.to_variant()) {
                log::warn!("Could not keep ghost mode of a contact: {e}");
            }
        }
    }

    /// Whether the messages viewed in the open chat are not reported: ghost
    /// mode is on for all chats or for this contact.
    pub(crate) fn is_ghost(&self) -> bool {
        self.ghost_mode() || self.contact_ghost_mode()
    }

    /// The user ghost mode can be turned on for in the open chat: the other
    /// side of a private or secret chat, but not the user themselves.
    fn ghost_contact_id(&self) -> Option<i64> {
        self.chat()
            .filter(|chat| !chat.is_own_chat())
            .and_then(|chat| chat.chat_type().user())
            .map(|user| user.id())
    }

    /// Follows the open chat and the `ghost-mode-users` setting.
    fn update_contact_ghost_mode(&self) {
        let imp = self.imp();
        let user_id = self.ghost_contact_id();

        self.update_contact_ghost_button();
        self.action_set_enabled("chat-history.ghost-contact", user_id.is_some());

        let settings = imp.settings.get().and_then(Option::as_ref);
        self.apply_contact_ghost_mode(
            user_id
                .zip(settings)
                .is_some_and(|(id, settings)| ghost_users(settings).contains(&id)),
        );
    }

    /// Shows the toggle in the header when the chat has a contact and there is
    /// room; the menu has the item in any case.
    fn update_contact_ghost_button(&self) {
        self.imp()
            .contact_ghost_button
            .set_visible(!self.narrow() && self.ghost_contact_id().is_some());
    }

    fn apply_contact_ghost_mode(&self, ghost_mode: bool) {
        if self.imp().contact_ghost_mode.replace(ghost_mode) == ghost_mode {
            return;
        }
        self.update_ghost_background();
        self.notify("contact-ghost-mode");
    }

    fn update_ghost_background(&self) {
        self.imp().background.set_ghost(self.is_ghost());
    }

    /// Shows the other topics of a forum beside the messages of a topic: on
    /// the left with their names when there is room, at the top as icons
    /// otherwise, or as the `forum-topics-position` setting says.
    fn update_topics_bars(&self) {
        let imp = self.imp();
        let narrow = self.narrow();
        let position = imp
            .settings
            .get()
            .and_then(Option::as_ref)
            .map(|settings| settings.string("forum-topics-position"));

        let (left, top) = topics_bar_placement(position.as_deref().unwrap_or("auto"), narrow);
        let in_topic = self.topic().is_some();

        imp.side_topics_bar.set_visible(in_topic && left);
        imp.side_topics_bar.set_show_names(!narrow);
        imp.top_topics_bar.set_visible(in_topic && top);
        imp.top_topics_bar.set_show_names(!narrow);
    }

    /// The scrolled window of the messages.
    pub(crate) fn scrolled_window(&self) -> gtk::ScrolledWindow {
        self.imp().scrolled_window.get()
    }

    /// Where the other topics of a forum are shown, "left" or "top", and
    /// whether with their names, if they are shown.
    pub(crate) fn topics_bar(&self) -> Option<(&'static str, bool)> {
        let imp = self.imp();
        [
            ("left", &*imp.side_topics_bar),
            ("top", &*imp.top_topics_bar),
        ]
        .into_iter()
        .find(|(_, bar)| bar.is_visible())
        .map(|(position, bar)| (position, bar.show_names()))
    }

    fn replace_topic(&self, topic: Option<&model::ForumTopic>) {
        let imp = self.imp();

        if let (Some(old), Some(handler)) = (self.topic(), imp.topic_name_handler.take()) {
            old.disconnect(handler);
        }
        if self.topic().as_ref() == topic {
            return;
        }

        if let Some(topic) = topic {
            let handler = topic.connect_name_notify(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_| obj.notify("topic-name")
            ));
            imp.topic_name_handler.replace(Some(handler));
        }
        imp.topic.replace(topic.cloned());
        self.follow_unread_counts();

        self.notify("topic");
        self.notify("topic-name");
    }

    /// Follows the unread messages and mentions of the chat, or of its topic
    /// in a forum, which the corner buttons show.
    fn follow_unread_counts(&self) {
        let imp = self.imp();

        for (object, handler) in imp.unread_handlers.take() {
            object.disconnect(handler);
        }

        let source: Option<glib::Object> = match (self.topic(), self.chat()) {
            (Some(topic), _) => Some(topic.upcast()),
            (None, Some(chat)) => Some(chat.upcast()),
            (None, None) => None,
        };
        if let Some(source) = source {
            let handlers = ["unread-count", "unread-mention-count"]
                .into_iter()
                .map(|property| {
                    let handler = source.connect_notify_local(
                        Some(property),
                        clone!(
                            #[weak(rename_to = obj)]
                            self,
                            move |_, _| obj.update_corner_buttons()
                        ),
                    );
                    (source.clone(), handler)
                })
                .collect();
            imp.unread_handlers.replace(handlers);
        }

        self.update_corner_buttons();
    }

    /// The unread messages and the unread mentions of the chat, or of its
    /// topic in a forum.
    fn unread_counts(&self) -> (i32, i32) {
        match (self.topic(), self.chat()) {
            (Some(topic), _) => (topic.unread_count(), topic.unread_mention_count()),
            (None, Some(chat)) => (chat.unread_count(), chat.unread_mention_count()),
            (None, None) => (0, 0),
        }
    }

    /// Shows the unread messages on the scroll-down button, and the mention
    /// button when there are unread mentions, with their number.
    fn update_corner_buttons(&self) {
        let imp = self.imp();
        let (unread, mentions) = self.unread_counts();

        imp.unread_count_label.set_label(&unread.to_string());
        imp.unread_count_label.set_visible(unread > 0);
        imp.mention_count_label.set_label(&mentions.to_string());
        imp.mention_corner.set_visible(mentions > 0);
    }

    /// What the corner buttons show: whether the scroll-down button is
    /// shown, its unread count (0 when hidden), and the unread mentions on
    /// the mention button (0 when it is hidden).
    pub(crate) fn corner_buttons(&self) -> (bool, i32, i32) {
        let imp = self.imp();
        let count = |label: &gtk::Label| -> i32 {
            if label.is_visible() {
                label.label().parse().unwrap_or_default()
            } else {
                0
            }
        };
        (
            imp.scroll_down_revealer.reveals_child(),
            count(&imp.unread_count_label),
            if imp.mention_corner.is_visible() {
                count(&imp.mention_count_label)
            } else {
                0
            },
        )
    }

    /// Whether `model` is the history that is shown. The tasks that load a
    /// history outlive it when another chat is opened meanwhile: from then
    /// on the view, its scroll position and its loading state belong to the
    /// other history, and they must leave them alone.
    fn is_current(&self, model: &model::ChatHistoryModel) -> bool {
        self.imp().model.borrow().as_ref() == Some(model)
    }

    /// Follows a change of the scroll position: whether the view sticks to
    /// the bottom, and the end of a scroll to the bottom.
    fn follow_scroll(&self, adj: &gtk::Adjustment) {
        let imp = self.imp();

        // The slide to a new message moves the view on every frame, and the
        // list view may move it back in between while it lays out the new
        // row: that is no scroll of the user away from the bottom. It ends
        // at the bottom.
        if imp.slide_animation.borrow().is_some() {
            return;
        }

        if imp.is_loading_messages.get() && !imp.is_scroll_loading.get() {
            return;
        }

        if imp.is_auto_scrolling.get() {
            if is_at_bottom(adj) {
                imp.is_auto_scrolling.set(false);
                self.set_sticky(true);
                return;
            }
            if !scrolled_away_from_auto_scroll(
                imp.auto_scroll_value.get(),
                adj.value(),
                adj.page_size(),
            ) {
                imp.auto_scroll_value
                    .set(imp.auto_scroll_value.get().max(adj.value()));
                return;
            }
            // The user scrolled up: GTK cut the scroll to the bottom short,
            // or the user did, and the flag stayed up, so that the view
            // stayed sticky and the scroll-down button hidden.
            log::debug!("Scroll to the bottom ended by a scroll up");
            imp.is_auto_scrolling.set(false);
        }
        self.set_sticky(is_at_bottom(adj));
    }

    /// Loads more messages of the shown history when the loaded ones do not
    /// reach far enough beyond the view, see `wanted_load`.
    ///
    /// This is the only way messages are loaded once a history is opened,
    /// and it goes by the state of the view, not by a scroll: it is called
    /// on every change of the scroll position, of the height of the list
    /// and of the view, and after every load. So a history that is shown
    /// keeps loading until its messages fill the view or TDLib answers that
    /// there are no more, however few messages its answers had. (It used to
    /// be the handler of the scrolls alone: a history left with fewer
    /// messages than fill the view, which cannot be scrolled, never loaded
    /// more.)
    fn load_more_if_needed(&self) {
        let imp = self.imp();

        // The history is being opened, or a load is in flight: it ends here
        // again.
        if imp.is_loading_messages.get() {
            return;
        }
        // A hidden view (behind the results of a search, too) is not laid out:
        // its size tells nothing.
        if !imp.list_view.is_mapped() {
            return;
        }
        let Some(model) = imp.model.borrow().clone() else {
            return;
        };

        let adj = imp.list_view.vadjustment().unwrap();
        let Some(load) = wanted_load(
            adj.value(),
            adj.page_size(),
            adj.upper(),
            model.has_older(),
            !model.at_newest(),
        ) else {
            return;
        };

        log::debug!(
            "Loading {load:?} messages (adj.value = {}, adj.upper = {}, adj.page_size = {})",
            adj.value(),
            adj.upper(),
            adj.page_size(),
        );

        imp.is_loading_messages.set(true);
        imp.is_scroll_loading.set(true);

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let rows = model.n_items();
                let result = match load {
                    Load::Older => {
                        model
                            .load_older_messages_when(30, obj.wait_for_scroll_to_settle())
                            .await
                    }
                    Load::Newer => model.load_newer_messages(50).await,
                };

                // Another history was opened meanwhile: the loading state is
                // its own.
                if !obj.is_current(&model) {
                    return;
                }
                let imp = obj.imp();
                imp.is_scroll_loading.set(false);
                imp.is_loading_messages.set(false);
                // Newer messages went below the view, which the list view
                // has not laid out yet: by its old height the view would
                // still be at the bottom, now of the newest messages, and
                // be kept there, scrolled down past all of them.
                let grew_below = load == Load::Newer && model.n_items() != rows;
                if !grew_below {
                    obj.update_sticky_after_loading();
                }

                match result {
                    // The list view lays the new messages out, and the
                    // change of its height brings the next load, if needed.
                    // Should it not change (the messages joined an album
                    // that is shown), look again in a moment.
                    Ok(true) => {
                        glib::timeout_future(std::time::Duration::from_millis(100)).await;
                        if obj.is_current(&model) {
                            obj.load_more_if_needed();
                        }
                    }
                    // That end is reached. The other one may be wanted.
                    Ok(false) => obj.load_more_if_needed(),
                    Err(model::ChatHistoryError::AlreadyLoading) => {
                        log::debug!("A load of the history is already in flight");
                    }
                    // The next change of the view tries again.
                    Err(model::ChatHistoryError::Tdlib(e)) => {
                        log::warn!("Couldn't load more chat messages: {:?}", e);
                    }
                }
            }
        ));
    }

    /// Opens the history of the chat, or of its topic, at the first unread
    /// message.
    fn open_history(&self, chat: &model::Chat) {
        // The new messages are the ones of this chat, or topic.
        self.imp().new_messages_after.set(0);
        match self.topic() {
            Some(topic) => {
                let model = model::ChatHistoryModel::new_for_topic(chat, &topic);
                self.set_history_model(chat, &model);
            }
            // The messages of a forum are only shown in their topics.
            None if chat.is_forum() => self.clear_history_model(),
            None => {
                let model = model::ChatHistoryModel::new(chat);
                self.set_history_model(chat, &model);
            }
        }
    }

    fn clear_history_model(&self) {
        let imp = self.imp();
        imp.list_view.set_model(None::<&gtk::SelectionModel>);
        self.replace_model(None);
        self.set_highlighted_message_id(0);
    }

    /// The unread count and the last read message of the chat, or of its
    /// topic.
    fn unread_state(&self, chat: &model::Chat) -> (i32, i64) {
        match self.topic() {
            Some(topic) => (topic.unread_count(), topic.last_read_inbox_message_id()),
            None => (chat.unread_count(), chat.last_read_inbox_message_id()),
        }
    }

    /// Creates the model shown by the list view, which wraps the chat history
    /// together with the sponsored messages, if needed.
    fn create_list_model(
        &self,
        chat: &model::Chat,
        model: &model::ChatHistoryModel,
    ) -> gio::ListModel {
        if matches!(chat.chat_type(), model::ChatType::Supergroup(supergroup) if supergroup.is_channel())
        {
            let list = gio::ListStore::new::<gio::ListModel>();

            // We need to create a list here so that we can append the sponsored message
            // to the chat history in the GtkListView using a GtkFlattenListModel
            let sponsored_message_list = gio::ListStore::new::<model::SponsoredMessage>();
            list.append(&sponsored_message_list);
            self.request_sponsored_message(chat, &sponsored_message_list);

            list.append(model);

            gtk::FlattenListModel::new(Some(list)).upcast()
        } else {
            model.clone().upcast()
        }
    }

    /// The number of sponsored messages shown before the chat history in the
    /// list view.
    fn sponsored_message_count(&self) -> u32 {
        let imp = self.imp();

        let Some(list_model) = imp.list_view.model() else {
            return 0;
        };

        let history_count = imp.model.borrow().as_ref().map_or(0, |m| m.n_items());

        list_model.n_items().saturating_sub(history_count)
    }

    /// Loads a window of messages around the anchor of the chat history and
    /// scrolls the list view to it.
    async fn load_around_anchor(&self, model: &model::ChatHistoryModel) {
        let imp = self.imp();

        let anchor = model.anchor();

        if let Err(e) = model.load_around_anchor().await {
            log::warn!("Couldn't load the messages around the anchor: {}", e);
            self.end_highlight_later(anchor);
            return;
        }

        let Some(mut position) = model.find_message_position(anchor) else {
            self.end_highlight_later(anchor);
            return;
        };

        // Show the unread messages below the anchor instead of the anchor itself
        if model.is_unread_anchor() {
            let unread_count = self
                .chat()
                .map(|chat| self.unread_state(&chat).0)
                .unwrap_or_default();
            position = position.saturating_sub(unread_count as u32);
        }

        position += self.sponsored_message_count();

        // Another chat was opened while the messages were loading: the list
        // view shows its history, maybe still empty, not this one.
        if imp.model.borrow().as_ref() != Some(model) {
            return;
        }

        // The list view shows the history in reverse order (newest at the bottom)
        let n_items = imp.list_view.model().map_or(0, |m| m.n_items());
        if n_items == 0 {
            self.end_highlight_later(anchor);
            return;
        }
        let position = n_items.saturating_sub(1).saturating_sub(position);

        imp.list_view
            .scroll_to(position, gtk::ListScrollFlags::NONE, None);

        // The rows are measured with estimated heights first. Once photos
        // and other media have their real height, the rows above the anchor
        // grow and push it out of view, so it is scrolled to again after
        // the layout settled.
        for delay in [50, 200] {
            glib::timeout_future(std::time::Duration::from_millis(delay)).await;
            let Some(current) = imp.model.borrow().as_ref().cloned() else {
                break;
            };
            if &current != model || imp.list_view.model().map_or(0, |m| m.n_items()) != n_items {
                // Another history was set, or messages were added meanwhile.
                break;
            }
            imp.list_view
                .scroll_to(position, gtk::ListScrollFlags::NONE, None);
        }

        self.end_highlight_later(anchor);
    }

    /// Installs the chat history model in the list view and fills it
    /// asynchronously.
    ///
    /// If the model is anchored at the newest message, the history is filled
    /// from the newest end until the viewport can scroll, e.g. when opening
    /// a chat without unread messages or jumping to its newest message.
    /// Otherwise, a window of messages is loaded around the anchor and the
    /// viewport is positioned at it, e.g. when opening a chat with unread
    /// messages or jumping to a specific message.
    fn set_history_model(&self, chat: &model::Chat, model: &model::ChatHistoryModel) {
        let imp = self.imp();

        // A highlight belongs to the history that was jumped to.
        if model.anchor() != imp.highlighted_message_id.get() {
            self.set_highlighted_message_id(0);
        }

        // A scroll to the bottom of the previous history that has not
        // reached it yet is over: the scroll handler, which ends it, ignores
        // the scrolls while loading, and the growing rows of this history
        // would otherwise keep scrolling it to the bottom, away from the
        // message it is opened at.
        imp.is_auto_scrolling.set(false);
        // Neither is the view at the bottom of this history before it is
        // filled: still sticky from the previous one, it was scrolled down
        // at every row laid out, away from the message it is opened at,
        // and that scroll to the bottom outlived the fill. (A history
        // opened at its newest messages is being filled from here on, so
        // that the scroll-down button does not flash up.)
        imp.is_filling.set(model.at_newest());
        self.set_sticky(false);

        // Claim the loading flag synchronously, so that the scroll handler
        // can't start a concurrent load before the initial fill below had
        // a chance to run. A scroll load of the previous history that is
        // still in flight no longer owns the flag, and it doesn't clear it
        // in the middle of the fill when it ends.
        imp.is_loading_messages.set(true);
        imp.is_scroll_loading.set(false);

        let list_view_model = self.create_list_model(chat, model);

        // The model keeps the newest message first, the list view shows the
        // newest message at the bottom.
        let list_view_model = model::ReversedListModel::new(&list_view_model);
        let selection = gtk::NoSelection::new(Some(list_view_model));
        imp.list_view.set_model(Some(&selection));

        // The new messages stay marked when the history is opened again
        // elsewhere, e.g. at the newest messages.
        if model.is_unread_anchor() {
            imp.new_messages_after.set(model.anchor());
        }
        self.replace_model(Some(model));

        utils::spawn(clone!(
            #[strong(rename_to = obj)]
            self,
            #[strong]
            model,
            async move {
                // Another history was opened before this one got its turn.
                if !obj.is_current(&model) {
                    return;
                }
                let imp = obj.imp();

                log::debug!(
                    "Filling chat history (at_newest = {}, is_unread_anchor = {})",
                    model.at_newest(),
                    model.is_unread_anchor(),
                );

                let scrollbar = imp.scrolled_window.vscrollbar();
                scrollbar.set_visible(false);
                // A history opened at its newest messages is filled from the
                // top, away from the bottom it ends up at.
                imp.is_filling.set(model.at_newest());
                obj.update_scroll_down_button();

                let adj = imp.list_view.vadjustment().unwrap();
                adj.set_value(0.0);

                if obj.chat().is_some() {
                    if model.at_newest() {
                        obj.fill_from_newest(&model).await;
                        if !obj.is_current(&model) {
                            return;
                        }

                        log::debug!(
                            "Setting sticky (adj.value = {}, adj.upper = {}, adj.page_size = {}, n_items = {})",
                            adj.value(),
                            adj.upper(),
                            adj.page_size(),
                            model.n_items(),
                        );
                        obj.set_sticky(true);
                        obj.scroll_down();
                    } else {
                        log::debug!("Loading messages around the anchor");
                        obj.load_around_anchor(&model).await;
                        if !obj.is_current(&model) {
                            return;
                        }

                        log::debug!("Anchor window loaded (n_items = {})", model.n_items());

                        obj.set_sticky(false);
                    }
                }

                log::debug!(
                    "Chat history fill done (n_items = {}), showing scrollbar",
                    model.n_items(),
                );
                scrollbar.set_visible(true);

                imp.is_loading_messages.set(false);
                obj.update_sticky_after_loading();
                imp.is_filling.set(false);
                obj.update_scroll_down_button();

                if obj.chat().is_some() {
                    obj.view_messages();
                }

                // TDLib answers with as many messages as it likes, with few
                // of a chat it has not in memory: what is loaded so far may
                // not fill the view, or not on both sides of the anchor.
                obj.load_more_if_needed();
            }
        ));
    }

    /// Loads the newest messages of `model` until they fill the view, in
    /// progressively smaller chunks, so that the first paint happens after
    /// a single TDLib request. It ends early when another history is opened
    /// meanwhile, see `is_current`.
    async fn fill_from_newest(&self, model: &model::ChatHistoryModel) {
        let adj = self.imp().list_view.vadjustment().unwrap();
        let mut limit = INITIAL_LOAD_LIMIT;
        let mut loaded = false;

        // Load until the messages fill the view. (This used to wait for the
        // value to leave 0, which only happened with the reversed list view
        // of the patched GTK; with a plain list view 0 is the top and stays
        // so, and the whole history was loaded.)
        loop {
            // Let the list lay out what is loaded.
            glib::timeout_future(std::time::Duration::from_millis(20)).await;
            if !self.is_current(model) {
                return;
            }
            if adj.upper() > adj.page_size() * 1.5 {
                return;
            }
            // A hidden view is not laid out, and nothing tells how much
            // fills it: `load_more_if_needed` goes on once it is shown.
            if loaded && !self.imp().list_view.is_mapped() {
                return;
            }
            let adj_value = adj.value();
            let adj_upper = adj.upper();
            let adj_page_size = adj.page_size();
            match model.load_older_messages(limit).await {
                Ok(true) => {
                    log::debug!(
                        "Loaded older messages (limit = {limit}, remaining = true, adj.value = {adj_value}, adj.upper = {adj_upper}, adj.page_size = {adj_page_size})"
                    );
                    loaded = true;
                    limit = (limit / 2).max(2);
                }
                Ok(false) => {
                    log::debug!(
                        "No more older messages (limit = {limit}, adj.value = {adj_value}, adj.upper = {adj_upper}, adj.page_size = {adj_page_size})"
                    );
                    return;
                }
                Err(model::ChatHistoryError::AlreadyLoading) => {
                    // Another load is in flight. Try again after giving it
                    // a chance to finish.
                    log::debug!(
                        "load_older_messages already in flight (limit = {limit}), retrying"
                    );
                    glib::timeout_future(std::time::Duration::from_millis(20)).await;
                }
                Err(model::ChatHistoryError::Tdlib(e)) => {
                    log::warn!("Couldn't load initial history messages: {e:?}");
                    return;
                }
            }
        }
    }

    /// Shows the message with the specified id in the chat history, loading
    /// the messages around it instead of the whole history in between.
    fn jump_to_message(&self, message_id: i64) {
        // From elsewhere (the profile) while the results are shown.
        if self.imp().search_mode.get() == SearchMode::Results {
            self.end_search();
        }
        self.show_message(message_id, true);
    }

    /// Shows the history at the message, tinted for a moment if `highlight`.
    fn show_message(&self, message_id: i64, highlight: bool) {
        let highlighted_id = if highlight { message_id } else { 0 };
        let Some(chat) = self.chat() else {
            return;
        };

        // In a forum, the message is shown in its topic, which may be
        // another one than the one that is shown.
        if let Some(topics) = chat.forum_topics() {
            utils::spawn(clone!(
                #[weak(rename_to = obj)]
                self,
                async move {
                    match topic_of_message(&chat, &topics, message_id).await {
                        Ok(topic) => {
                            if obj.chat().as_ref() != Some(&chat) {
                                return;
                            }
                            obj.set_topic(Some(&topic));
                            let model = model::ChatHistoryModel::new_for_message_in_topic(
                                &chat, &topic, message_id,
                            );
                            obj.set_highlighted_message_id(highlighted_id);
                            obj.set_history_model(&chat, &model);
                        }
                        Err(e) => {
                            log::warn!("Couldn't find the topic of the message {message_id}: {e:?}")
                        }
                    }
                }
            ));
            return;
        }

        let model = model::ChatHistoryModel::new_for_message(&chat, message_id);

        self.set_highlighted_message_id(highlighted_id);
        self.set_history_model(&chat, &model);
    }

    /// Replaces the history model, and follows its messages for the "New
    /// Messages" bar.
    fn replace_model(&self, model: Option<&model::ChatHistoryModel>) {
        let imp = self.imp();
        if let (Some(old), Some(handler)) = (imp.model.take(), imp.model_handler.take()) {
            old.disconnect(handler);
        }
        if let Some(model) = model {
            let handler = model.connect_items_changed(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_, _, _, _| obj.update_first_new_message_id()
            ));
            imp.model_handler.replace(Some(handler));
        }
        imp.model.replace(model.cloned());
        self.update_first_new_message_id();
    }

    /// The oldest new message shown, which the "New Messages" bar is above,
    /// or 0.
    pub(crate) fn first_new_message_id(&self) -> i64 {
        self.imp().first_new_message_id.get()
    }

    fn update_first_new_message_id(&self) {
        let imp = self.imp();
        let after = imp.new_messages_after.get();
        let id = imp.model.borrow().as_ref().map_or(0, |model| {
            first_new_message_id(
                after,
                model
                    .iter::<model::ChatHistoryItem>()
                    .filter_map(Result::ok)
                    .filter_map(|item| item.message().map(|m| (m.id(), m.is_outgoing()))),
            )
        });
        if imp.first_new_message_id.replace(id) == id {
            return;
        }
        let mut child = imp.list_view.first_child();
        while let Some(widget) = child {
            if let Some(row) = widget.first_child().and_downcast::<ui::ChatHistoryRow>() {
                row.sync_new_messages_bar();
            }
            child = widget.next_sibling();
        }
    }

    /// The message that was jumped to, e.g. from the profile or a reply,
    /// which is tinted for a moment, or 0.
    pub(crate) fn highlighted_message_id(&self) -> i64 {
        self.imp().highlighted_message_id.get()
    }

    fn set_highlighted_message_id(&self, message_id: i64) {
        let imp = self.imp();
        if imp.highlighted_message_id.get() == message_id {
            return;
        }
        imp.highlighted_message_id.set(message_id);
        imp.highlight_generation
            .set(imp.highlight_generation.get().wrapping_add(1));

        // The rows that are shown follow at once, the others when they are
        // shown.
        let mut child = imp.list_view.first_child();
        while let Some(widget) = child {
            if let Some(row) = widget.first_child().and_downcast::<ui::ChatHistoryRow>() {
                row.sync_highlight();
            }
            child = widget.next_sibling();
        }
    }

    /// Ends the highlight of `message_id` after a moment, once it was
    /// scrolled to.
    fn end_highlight_later(&self, message_id: i64) {
        let imp = self.imp();
        if imp.highlighted_message_id.get() != message_id {
            return;
        }
        let generation = imp.highlight_generation.get();

        glib::timeout_add_local_once(
            HIGHLIGHT_DURATION,
            clone!(
                #[weak(rename_to = obj)]
                self,
                move || {
                    if obj.imp().highlight_generation.get() == generation {
                        obj.set_highlighted_message_id(0);
                    }
                }
            ),
        );
    }

    pub(crate) fn sticky(&self) -> bool {
        self.imp().sticky.get()
    }

    fn set_sticky(&self, sticky: bool) {
        if self.sticky() == sticky {
            return;
        }

        log::debug!("Sticky = {sticky}");
        self.imp().sticky.set(sticky);
        self.update_scroll_down_button();
        self.notify("sticky");
    }

    /// Whether the history opened at its newest messages is being filled.
    pub(crate) fn is_filling(&self) -> bool {
        self.imp().is_filling.get()
    }

    /// Shows the scroll-down button away from the bottom, but not while the
    /// history opened at its newest messages is filled: they are laid out
    /// from the top, so the button flashed up on each opening.
    fn update_scroll_down_button(&self) {
        let imp = self.imp();
        let shown = scroll_down_button_shown(self.sticky(), imp.is_filling.get());
        imp.scroll_down_revealer.set_reveal_child(shown);
        // The mention button keeps its distance from the bottom when the
        // scroll-down button below it is hidden.
        if shown {
            imp.scroll_down_revealer
                .remove_css_class("scroll-down-hidden");
        } else {
            imp.scroll_down_revealer.add_css_class("scroll-down-hidden");
        }
    }

    pub(crate) fn is_secret_chat(&self) -> bool {
        self.imp().is_secret_chat.get()
    }

    fn set_is_secret_chat(&self, is_secret_chat: bool) {
        if self.is_secret_chat() == is_secret_chat {
            return;
        }

        self.imp().is_secret_chat.set(is_secret_chat);
        self.notify("is-secret-chat");
    }

    /// Scrolls to the bottom again if the view is kept there, after the height
    /// of the list or of the view changed. Both are notified before the change
    /// of the position that comes with them, so that `follow_scroll` does not
    /// take it for a scroll of the user.
    fn keep_at_bottom(&self) {
        let imp = self.imp();
        // The slide follows the bottom by itself.
        if imp.slide_animation.borrow().is_some() {
            return;
        }
        if self.sticky() || imp.is_auto_scrolling.get() {
            log::debug!("The height changed at the bottom, scrolling down");
            self.scroll_down();
        }
    }

    fn scroll_down(&self) {
        let imp = self.imp();

        imp.is_auto_scrolling.set(true);

        let adj = imp.list_view.vadjustment().unwrap();
        imp.auto_scroll_value.set(adj.value());
        log::debug!(
            "Scrolling down (adj.value = {}, adj.upper = {}, adj.page_size = {})",
            adj.value(),
            adj.upper(),
            adj.page_size(),
        );
        imp.scrolled_window
            .emit_by_name::<bool>("scroll-child", &[&gtk::ScrollType::End, &false]);

        // Already at the bottom, the scroll changes nothing and no change of
        // the position would end it: the flag stayed up, and scrolling up
        // later kept the view sticky and the scroll-down button hidden.
        if is_at_bottom(&adj) {
            imp.is_auto_scrolling.set(false);
            self.set_sticky(true);
        }
    }

    /// Scrolls smoothly to the bottom, so that a new message slides in from
    /// there, as in the official clients.
    ///
    /// The bottom is taken again on every frame: the new row is inserted and
    /// laid out, a photo grows to its size, while the slide runs. Once it is
    /// over, the view is scrolled to the very bottom as by `scroll_down`.
    /// With animations turned off, it ends at once.
    fn slide_down(&self) {
        let imp = self.imp();
        // Cloned out: with animations turned off, the animation is done, and
        // forgotten, right in play().
        let running = imp.slide_animation.borrow().clone();
        if let Some(animation) = running {
            // Already sliding: it starts again, to the new bottom.
            animation.reset();
            animation.play();
            return;
        }

        let adj = imp.list_view.vadjustment().unwrap();
        log::debug!(
            "Sliding down (adj.value = {}, adj.upper = {}, adj.page_size = {})",
            adj.value(),
            adj.upper(),
            adj.page_size(),
        );
        imp.is_auto_scrolling.set(true);

        let from = Cell::new(adj.value());
        let target = adw::CallbackAnimationTarget::new(clone!(
            #[weak(rename_to = obj)]
            self,
            move |progress| {
                let adj = obj.imp().list_view.vadjustment().unwrap();
                let bottom = adj.upper() - adj.page_size();
                if progress == 0.0 {
                    from.set(adj.value());
                }
                adj.set_value(slide_position(from.get(), bottom, progress));
            }
        ));
        // Not adw::TimedAnimation::new(), which leaks the animation (see the
        // fade animation of MediaViewer).
        let animation = adw::TimedAnimation::builder()
            .widget(self)
            .value_from(0.0)
            .value_to(1.0)
            .duration(SLIDE_DOWN_DURATION_MS)
            .easing(adw::Easing::EaseOutCubic)
            .target(&target)
            .build();
        animation.connect_done(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| {
                obj.imp().slide_animation.replace(None);
                obj.set_sticky(true);
                obj.scroll_down();
            }
        ));
        imp.slide_animation.replace(Some(animation.clone()));
        animation.play();
    }

    /// Stops the slide to a new message, if it runs, where the view is: the
    /// user scrolls. Whether the view is at the bottom is taken from there.
    pub(crate) fn stop_slide(&self) {
        let imp = self.imp();
        let Some(animation) = imp.slide_animation.take() else {
            return;
        };
        log::debug!("Slide stopped by a scroll of the user");
        animation.pause();
        imp.is_auto_scrolling.set(false);
        let adj = imp.list_view.vadjustment().unwrap();
        self.set_sticky(is_at_bottom(&adj));
    }

    /// Waits until the scroll settles: no finger is on the touchscreen and
    /// the position stopped changing, e.g. at the end of a kinetic scroll.
    ///
    /// Older messages are inserted above the view only then. The list view
    /// keeps the visible messages in place by moving the scroll position by
    /// the height of what was inserted above them (and by the error of the
    /// height it estimated for rows not shown yet). The kinetic scroll of
    /// `GtkScrolledWindow` after a fling on a touchpad sets the position from
    /// where it started, without that shift, on the next frame: the view
    /// jumped by the height of the inserted messages. The touchscreen no
    /// longer goes through it, see `setup_touch_scrolling`, and the mouse
    /// wheel scrolls from the current position.
    ///
    /// TODO: This works around GTK, where the proper fix belongs, see
    /// `setup_touch_scrolling`.
    fn wait_for_scroll_to_settle(&self) -> impl Future<Output = ()> + 'static {
        let obj = self.downgrade();
        async move {
            loop {
                let Some(obj) = obj.upgrade() else {
                    return;
                };
                let imp = obj.imp();
                let now = glib::monotonic_time();
                if scroll_settled(
                    imp.active_touches.get(),
                    now - imp.last_touch_time.get(),
                    now - imp.last_scroll_time.get(),
                ) {
                    obj.keep_top_divider_out_of_anchor();
                    return;
                }
                drop(obj);
                glib::timeout_future(std::time::Duration::from_millis(50)).await;
            }
        }
    }

    /// At the very top, the list view keeps in place the first row, the day
    /// divider of the oldest loaded messages. The insertion of older messages
    /// of the same day removes it (a new one goes above them), the list view
    /// loses what it kept in place and the view jumped to the inserted
    /// messages. Scrolling to the row below it, already in view, makes the
    /// list view keep that one instead, without moving.
    fn keep_top_divider_out_of_anchor(&self) {
        let imp = self.imp();
        let adj = imp.list_view.vadjustment().unwrap();
        let n_items = imp.list_view.model().map_or(0, |m| m.n_items());
        if adj.value() < 1.0 && n_items > 1 {
            imp.list_view.scroll_to(1, gtk::ListScrollFlags::NONE, None);
        }
    }

    /// Scrolls by touch instead of `GtkScrolledWindow`.
    ///
    /// Its drag and kinetic scroll set the position from where they started,
    /// on every event and frame. The list view moves the position to keep the
    /// visible rows in place whenever the rows above them change their
    /// height: when older messages are inserted, and on nearly every frame,
    /// since rows not in view get an estimated height that changes as rows
    /// come into view. GTK overwrote these shifts and the view jumped back
    /// and forth by up to hundreds of pixels. Here the drag and the fling
    /// move the position by their own change only.
    ///
    /// TODO: The proper fix belongs in GTK: `GtkScrolledWindow` should
    /// follow a change of the position by someone else during a drag or a
    /// kinetic scroll. The kinetic scroll of a touchpad still has the issue.
    fn setup_touch_scrolling(&self) {
        let imp = self.imp();
        // Turns off the drag, swipe and long press of the scrolled window.
        imp.scrolled_window.set_kinetic_scrolling(false);

        let drag = gtk::GestureDrag::new();
        drag.set_touch_only(true);
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        drag.connect_drag_begin(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, _, _| {
                obj.stop_fling();
                obj.stop_slide();
                let imp = obj.imp();
                imp.drag_claimed.set(false);
                imp.drag_last_y.set(0.0);
            }
        ));
        drag.connect_drag_update(clone!(
            #[weak(rename_to = obj)]
            self,
            move |gesture, _, offset_y| {
                let imp = obj.imp();
                if !imp.drag_claimed.get() {
                    let threshold = obj.settings().gtk_dnd_drag_threshold() as f64;
                    if offset_y.abs() < threshold {
                        return;
                    }
                    imp.drag_claimed.set(true);
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                }
                let delta = offset_y - imp.drag_last_y.replace(offset_y);
                let adj = imp.list_view.vadjustment().unwrap();
                adj.set_value(adj.value() - delta);
            }
        ));

        let swipe = gtk::GestureSwipe::new();
        swipe.set_touch_only(true);
        swipe.set_propagation_phase(gtk::PropagationPhase::Capture);
        swipe.group_with(&drag);
        swipe.connect_swipe(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, _, velocity_y| {
                if obj.imp().drag_claimed.get() {
                    obj.start_fling(-velocity_y);
                }
            }
        ));

        imp.scrolled_window.add_controller(drag);
        imp.scrolled_window.add_controller(swipe);
    }

    /// Continues a touch drag with a decelerating scroll, as GTK does.
    fn start_fling(&self, velocity: f64) {
        self.stop_fling();
        if velocity.abs() < FLING_MIN_VELOCITY {
            return;
        }
        let imp = self.imp();
        imp.fling_velocity.set(velocity);
        imp.fling_last_frame.set(0);
        let id = imp.scrolled_window.add_tick_callback(clone!(
            #[weak(rename_to = obj)]
            self,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move |_, clock| {
                let imp = obj.imp();
                let now = clock.frame_time();
                let last = imp.fling_last_frame.replace(now);
                if last == 0 {
                    return glib::ControlFlow::Continue;
                }
                let dt = (now - last) as f64 / 1_000_000.0;
                let velocity = fling_velocity_after(imp.fling_velocity.get(), dt);
                imp.fling_velocity.set(velocity);

                let adj = imp.list_view.vadjustment().unwrap();
                let max = adj.upper() - adj.page_size();
                let value = adj.value() + velocity * dt;
                adj.set_value(value);
                if velocity.abs() < FLING_MIN_VELOCITY || value <= adj.lower() || value >= max {
                    imp.fling_tick.take();
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            }
        ));
        imp.fling_tick.replace(Some(id));
    }

    fn stop_fling(&self) {
        if let Some(id) = self.imp().fling_tick.take() {
            id.remove();
        }
    }

    /// Catches up with the scrolls during a load, which the scroll handler
    /// ignores: a view that reached the bottom meanwhile (as after sending
    /// from an unread chat) kept the scroll-down button shown there.
    fn update_sticky_after_loading(&self) {
        let imp = self.imp();
        if imp.is_auto_scrolling.get() {
            return;
        }
        let adj = imp.list_view.vadjustment().unwrap();
        let at_newest = imp
            .model
            .borrow()
            .as_ref()
            .is_none_or(|model| model.at_newest());
        self.set_sticky(sticky_after_loading(is_at_bottom(&adj), at_newest));
    }

    /// Handles the scroll-down button press: shows the newest message of
    /// the chat, at the bottom.
    ///
    /// When the newest messages are loaded, the view is scrolled to them.
    /// Otherwise, e.g. when the chat was opened at its unread messages or
    /// after jumping to an old message, the history is re-opened at the
    /// newest message. It used to be re-opened at the first unread message
    /// when there were unread messages, which was where the view already
    /// was: the button seemed to do nothing, the newest messages were never
    /// shown and so never viewed, and the unread count stayed.
    fn handle_scroll_down(&self) {
        let at_newest = self
            .imp()
            .model
            .borrow()
            .as_ref()
            .is_none_or(|model| model.at_newest());
        log::debug!("Scroll-down button pressed (at_newest = {at_newest})");

        match scroll_down_move(at_newest) {
            ScrollDownMove::ScrollToBottom => {
                self.set_sticky(true);
                self.scroll_down();
            }
            ScrollDownMove::ReopenAtNewest => self.go_to_newest(),
        }
    }

    /// Handles the mention button press: shows the oldest unread message of
    /// the chat, or of its topic, that mentions the user. Viewing it marks
    /// it as read, so the next press goes to the next one.
    fn scroll_to_mention(&self) {
        let Some(chat) = self.chat() else {
            return;
        };
        let topic = self.topic();

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                match chat.oldest_unread_mention(topic.as_ref()).await {
                    Ok(Some(message_id)) => {
                        // The chat or the topic may have changed meanwhile.
                        if obj.chat().as_ref() == Some(&chat) && obj.topic() == topic {
                            obj.jump_to_message(message_id);
                        }
                    }
                    Ok(None) => log::debug!("No unread mention in chat {}", chat.id()),
                    Err(e) => log::warn!("Couldn't find the unread mentions: {e:?}"),
                }
            }
        ));
    }

    /// Re-opens the history at the newest message of the chat, discarding
    /// the currently loaded window. Used when the newest messages are not
    /// loaded anymore, e.g. after jumping to an old message.
    fn go_to_newest(&self) {
        let Some(chat) = self.chat() else {
            return;
        };

        // Not ChatHistoryModel::new, which opens chats with unread messages
        // at the first unread one.
        let model = match self.topic() {
            Some(topic) => model::ChatHistoryModel::new_at_newest_in_topic(&chat, &topic),
            None if chat.is_forum() => return,
            None => model::ChatHistoryModel::new_at_newest(&chat),
        };

        self.set_history_model(&chat, &model);
    }

    /// Schedules a flush of the viewed messages with a short delay, so that
    /// at most one `viewMessages` request is sent per delay interval.
    pub(crate) fn schedule_view_messages(&self) {
        let imp = self.imp();

        if imp.view_messages_scheduled.get() {
            return;
        }
        imp.view_messages_scheduled.set(true);

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                glib::timeout_future(std::time::Duration::from_millis(VIEW_MESSAGES_DELAY_MS))
                    .await;

                obj.imp().view_messages_scheduled.set(false);
                obj.view_messages();
            }
        ));
    }

    pub(crate) fn view_messages(&self) {
        let imp = self.imp();

        // Nobody sees them: Android keeps the window while the application is
        // not on screen.
        if imp.in_background.get() {
            return;
        }

        if imp.viewed_message_ids_changed.get() {
            imp.viewed_message_ids_changed.set(false);

            // In ghost mode nothing is reported: the messages stay unread and
            // their senders get no read receipt. Messages still on screen once
            // it is turned off are reported with the next change of the view.
            if self.is_ghost() {
                log::debug!("Ghost mode: viewed messages are not reported to TDLib");
                return;
            }

            // The report is delayed, and the chat may have been closed in
            // the meantime (switching chats, quitting).
            let Some(chat) = self.chat() else {
                return;
            };
            let chat_id = chat.id();
            let client_id = chat.session_().client_().id();
            let source = view_source(self.topic().is_some());
            let viewed_message_ids =
                Vec::from_iter(imp.viewed_message_ids.borrow().iter().copied());

            log::debug!(
                "Reporting {count} viewed messages to TDLib (chat_id = {chat_id})",
                count = viewed_message_ids.len(),
            );

            utils::spawn(async move {
                // TDLib can reject the request (a deleted chat, a network or
                // server error); the messages are then reported again the next
                // time they are viewed.
                if let Err(e) = tdlib::functions::view_messages(
                    chat_id,
                    viewed_message_ids,
                    source,
                    true,
                    client_id,
                )
                .await
                {
                    log::warn!("Could not mark messages of chat {chat_id} as viewed: {e:?}");
                }
            });
        }
    }
}

/// The users ghost mode is on for, from the `ghost-mode-users` setting.
fn ghost_users(settings: &gio::Settings) -> Vec<i64> {
    settings
        .value("ghost-mode-users")
        .get::<Vec<i64>>()
        .unwrap_or_default()
}

/// `users` with ghost mode turned on or off for `user_id`, the others kept.
fn with_ghost_user(mut users: Vec<i64>, user_id: i64, ghost_mode: bool) -> Vec<i64> {
    users.retain(|id| *id != user_id);
    if ghost_mode {
        users.push(user_id);
    }
    users
}

/// Whether a scroll settled: no finger is on the touchscreen (or none was
/// heard of for `TOUCH_STALE_US`) and the position did not change for
/// `SCROLL_SETTLE_DELAY_US`.
/// The velocity of a fling `dt` seconds later, decaying as the kinetic
/// scroll of `GtkScrolledWindow` does.
fn fling_velocity_after(velocity: f64, dt: f64) -> f64 {
    velocity * (-FLING_FRICTION * dt).exp()
}

fn scroll_settled(
    active_touches: u32,
    since_last_touch_us: i64,
    since_last_scroll_us: i64,
) -> bool {
    let fingers_down = active_touches > 0 && since_last_touch_us < TOUCH_STALE_US;
    !fingers_down && since_last_scroll_us >= SCROLL_SETTLE_DELAY_US
}

/// Whether the view shows the bottom of what is loaded, see
/// `BOTTOM_TOLERANCE`.
fn is_at_bottom(adj: &gtk::Adjustment) -> bool {
    at_bottom(adj.value(), adj.page_size(), adj.upper())
}

fn at_bottom(value: f64, page_size: f64, upper: f64) -> bool {
    value + page_size >= upper - BOTTOM_TOLERANCE
}

/// Whether the view was scrolled up from the furthest position the scroll
/// to the bottom reached, by more than the list view moves it when it
/// corrects the heights of the rows: by the user, as a scroll to the bottom
/// only goes down.
fn scrolled_away_from_auto_scroll(furthest: f64, value: f64, page_size: f64) -> bool {
    value < furthest - page_size
}

/// Whether the scroll-down button is shown: away from the bottom, unless the
/// history opened at its newest messages is being filled.
fn scroll_down_button_shown(sticky: bool, is_filling: bool) -> bool {
    !sticky && !is_filling
}

/// Whether the view is kept at the bottom once a load is over: only at the
/// bottom of the newest messages. The bottom of the loaded messages around
/// an old or unread message is not the bottom of the chat, and the button
/// stays there.
fn sticky_after_loading(at_bottom: bool, at_newest: bool) -> bool {
    at_bottom && at_newest
}

/// The oldest incoming message of `messages`, as their ids and whether they
/// are outgoing, that is newer than the last read message `after`; 0 if
/// there is none or no message was unread (`after` is 0).
/// The position of the view during the slide to the bottom, at `progress`
/// (0 to 1, eased) from `from` to `bottom`. It never goes past the bottom.
fn slide_position(from: f64, bottom: f64, progress: f64) -> f64 {
    let position = from + (bottom - from) * progress;
    if from <= bottom {
        position.min(bottom)
    } else {
        bottom
    }
}

fn first_new_message_id(after: i64, messages: impl Iterator<Item = (i64, bool)>) -> i64 {
    if after == 0 {
        return 0;
    }
    messages
        .filter(|&(id, is_outgoing)| id > after && !is_outgoing)
        .map(|(id, _)| id)
        .min()
        .unwrap_or(0)
}

/// Where the viewed messages are shown, for `viewMessages`. In a forum topic
/// TDLib reads the messages in the topic only when told so: without a source
/// it reads the history of the whole chat, and the unread count of the topic
/// stays as it was.
fn view_source(in_topic: bool) -> Option<tdlib::enums::MessageSource> {
    in_topic.then_some(tdlib::enums::MessageSource::ForumTopicHistory)
}

/// The responses of the delete dialog besides Cancel, for deleting only for
/// the user and for everyone, as far as all selected messages allow it.
fn delete_responses(for_me: bool, for_all: bool) -> Vec<&'static str> {
    let mut responses = vec![];
    if for_me {
        responses.push("me");
    }
    if for_all {
        responses.push("everyone");
    }
    responses
}

/// Whether a response of the delete dialog revokes the messages, `None` for
/// the responses that delete nothing.
fn revoke_of_response(response: &str) -> Option<bool> {
    match response {
        "me" => Some(false),
        "everyone" => Some(true),
        _ => None,
    }
}

/// The forum topic of the message `message_id` of the forum `chat`.
async fn topic_of_message(
    chat: &model::Chat,
    topics: &model::ForumTopicList,
    message_id: i64,
) -> Result<model::ForumTopic, tdlib::types::Error> {
    let message = match chat.message(message_id) {
        Some(message) => message,
        None => chat.fetch_message(message_id).await?,
    };
    topics.fetch_topic_of_message(&message).await
}

fn perform_chat_action<F, Fut>(chat: &model::Chat, op: F)
where
    F: Fn(i64, i32) -> Fut + 'static,
    Fut: Future<Output = Result<(), tdlib::types::Error>>,
{
    utils::spawn(clone!(
        #[weak]
        chat,
        async move {
            // TDLib rejects openChat and closeChat for a chat that it no
            // longer knows (deleted, left), which is no reason to abort.
            if let Err(e) = op(chat.id(), chat.session_().client_().id()).await {
                log::warn!("Failed to open or close chat {}: {e:?}", chat.id());
            }
        }
    ));
}

/// The text selected in the text view of a message. Only the label of the
/// one selected row (or album caption) has a text view, so the row decides,
/// not the number of selected messages (an album selects several).
fn selected_text_in(widget: &gtk::Widget) -> Option<String> {
    if let Some(label) = widget.downcast_ref::<ui::MessageLabel>() {
        return label.text_view().and_then(|_| label.selected_text());
    }

    let mut child = widget.first_child();
    while let Some(child_) = child {
        if let Some(text) = selected_text_in(&child_) {
            return Some(text);
        }
        child = child_.next_sibling();
    }

    None
}

/// Checks of the secret chat title (#625) that need GTK, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_check() {
    use crate::model::test_support::*;

    selection_gtk_check();
    message_tap_gtk_check();
    corner_buttons_gtk_check();
    ghost_background_gtk_check();
    contact_ghost_mode_gtk_check();

    eprintln!("secret chat style in the chat history");

    isolated(|| {
        let session = session();
        add_user(&session, 42);
        let secret = add_secret_chat(&session, 900, 7, 42);
        let alice = add_private_chat(&session, 42, 42, "Alice");

        let history = ChatHistory::new();
        history.set_chat(Some(&secret));
        assert!(history.is_secret_chat());
        history.set_chat(Some(&alice));
        assert!(!history.is_secret_chat());

        // Sending a message while the newest messages are not loaded shows
        // the newest ones, instead of queueing the message out of sight.
        eprintln!("sending from a history opened at the unread messages");
        let session2 = session.clone();
        let chat = add_private_chat(&session2, 43, 42, "Unread");
        session2.handle_update(tdlib::enums::Update::ChatReadInbox(
            tdlib::types::UpdateChatReadInbox {
                chat_id: 43,
                last_read_inbox_message_id: 5,
                unread_count: 10,
            },
        ));
        history.set_chat(Some(&chat));
        let model = || history.imp().model.borrow().clone().unwrap();
        assert!(
            !model().at_newest(),
            "the chat opens at its unread messages"
        );
        let mut sending = message(43, 1 << 40, DAY, 0, text("sent from here"));
        sending.sending_state = Some(tdlib::enums::MessageSendingState::Pending(
            tdlib::types::MessageSendingStatePending { sending_id: 0 },
        ));
        new_message(&session2, sending);
        assert!(model().at_newest(), "sending shows the newest messages");

        // The report of viewed messages is delayed (78359245); a chat closed
        // in the meantime must not crash it. glib catches panics inside
        // spawned futures, so the delayed call is made directly here.
        eprintln!("delayed view report after closing the chat");
        history.set_chat(None);
        history.imp().viewed_message_ids.borrow_mut().insert(1);
        history.imp().viewed_message_ids_changed.set(true);
        history.view_messages();
    });
}

/// Whether the menu model has an item that activates the action.
#[cfg(test)]
fn menu_has_action(menu: &gio::MenuModel, action: &str) -> bool {
    (0..menu.n_items()).any(|i| {
        let item_action = menu
            .item_attribute_value(i, "action", Some(glib::VariantTy::STRING))
            .and_then(|v| v.get::<String>());
        item_action.as_deref() == Some(action)
            || [gio::MENU_LINK_SECTION, gio::MENU_LINK_SUBMENU]
                .iter()
                .filter_map(|link| menu.item_link(i, link))
                .any(|linked| menu_has_action(&linked, action))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_go_through_the_own_messages_in_order() {
        let own = [10, 20, 30];
        assert_eq!(edit_candidates(&own, None, true), [2, 1, 0]);
        assert!(edit_candidates(&own, None, false).is_empty());
        assert_eq!(edit_candidates(&own, Some(30), true), [1, 0]);
        assert_eq!(edit_candidates(&own, Some(10), false), [1, 2]);
        assert!(edit_candidates(&own, Some(10), true).is_empty());
        assert!(edit_candidates(&own, Some(30), false).is_empty());
        // The edited message is not loaded (any more).
        assert_eq!(edit_candidates(&own, Some(25), true), [1, 0]);
        assert_eq!(edit_candidates(&own, Some(25), false), [2]);
    }

    /// Ghost mode is turned on and off for one contact, once, and the other
    /// contacts keep theirs.
    #[test]
    fn ghost_mode_of_a_contact_keeps_the_others() {
        assert_eq!(with_ghost_user(vec![], 137, true), [137]);
        assert_eq!(with_ghost_user(vec![42], 137, true), [42, 137]);
        assert_eq!(with_ghost_user(vec![137, 42], 137, true), [42, 137]);
        assert_eq!(with_ghost_user(vec![42, 137], 137, false), [42]);
        assert_eq!(with_ghost_user(vec![42], 137, false), [42]);
    }

    /// The slide goes from where the view was to the bottom, and never past
    /// it; a bottom that went up meanwhile is jumped to.
    #[test]
    fn slide_goes_to_the_bottom_and_not_past_it() {
        assert_eq!(slide_position(100.0, 237.0, 0.0), 100.0);
        assert_eq!(slide_position(100.0, 300.0, 0.5), 200.0);
        assert_eq!(slide_position(100.0, 237.0, 1.0), 237.0);
        assert_eq!(slide_position(100.0, 237.0, 1.2), 237.0);
        assert_eq!(slide_position(300.0, 137.0, 0.5), 137.0);
    }

    /// "For everyone" is offered only if every message allows it.
    #[test]
    fn delete_dialog_offers_what_all_messages_allow() {
        assert_eq!(delete_responses(true, false), ["me"]);
        assert_eq!(delete_responses(true, true), ["me", "everyone"]);
        assert_eq!(delete_responses(false, true), ["everyone"]);
        assert!(delete_responses(false, false).is_empty());
    }

    #[test]
    fn delete_responses_revoke_only_for_everyone() {
        assert_eq!(revoke_of_response("me"), Some(false));
        assert_eq!(revoke_of_response("everyone"), Some(true));
        assert_eq!(revoke_of_response("cancel"), None);
        assert_eq!(revoke_of_response(""), None);
    }

    /// Older messages wait for the fingers to leave the screen and for the
    /// kinetic scroll to stop.
    #[test]
    fn scroll_settles_without_fingers_and_movement() {
        let still = SCROLL_SETTLE_DELAY_US;
        assert!(scroll_settled(0, 0, still));
        // The kinetic scroll is still moving the view.
        assert!(!scroll_settled(0, 0, still - 1));
        // A finger holds the view.
        assert!(!scroll_settled(1, 0, still * 137));
        assert!(!scroll_settled(1, TOUCH_STALE_US - 1, still));
        // An end of a touch that never arrived does not hold it forever.
        assert!(scroll_settled(1, TOUCH_STALE_US, still));
    }

    /// A fling slows down as the kinetic scroll of GTK does, in either
    /// direction, and keeps its direction.
    #[test]
    fn fling_decelerates() {
        let velocity = 137.0 * 10.0;
        assert_eq!(fling_velocity_after(velocity, 0.0), velocity);
        let later = fling_velocity_after(velocity, 1.0);
        assert!((later - velocity * (-FLING_FRICTION).exp()).abs() < 1e-9);
        // Two frames decelerate as much as one frame of their total length.
        let two_frames = fling_velocity_after(fling_velocity_after(-velocity, 0.016), 0.016);
        assert!((two_frames - fling_velocity_after(-velocity, 0.032)).abs() < 1e-9);
        assert!(two_frames < 0.0 && two_frames > -velocity);
    }

    /// The scroll-down button ends at the newest message: scrolling to it
    /// when it is loaded, loading the history there otherwise, also when
    /// the chat was opened at its unread messages (it used to re-open the
    /// history at them, where the view already was).
    /// A list that does not fill the view cannot be scrolled, so it loads
    /// more by its size alone, until TDLib has nothing more: a short answer
    /// of TDLib used to leave it with the few messages it had.
    #[test]
    fn a_history_that_does_not_fill_the_view_loads_more() {
        // Three messages in a view of 500: nothing to scroll.
        assert_eq!(
            wanted_load(0.0, 500.0, 166.0, true, false),
            Some(Load::Older)
        );
        assert_eq!(
            wanted_load(0.0, 500.0, 500.0, true, false),
            Some(Load::Older)
        );
        // The newer messages first, then the older ones.
        assert_eq!(
            wanted_load(0.0, 500.0, 166.0, true, true),
            Some(Load::Newer)
        );
        // Only what TDLib has not ended.
        assert_eq!(
            wanted_load(0.0, 500.0, 166.0, false, true),
            Some(Load::Newer)
        );
        assert_eq!(wanted_load(0.0, 500.0, 166.0, false, false), None);
        // Before the first layout nothing is known about the view.
        assert_eq!(wanted_load(0.0, 0.0, 0.0, true, true), None);
    }

    #[test]
    fn a_long_history_loads_more_near_its_ends() {
        let (page, upper) = (500.0, 10_000.0);
        // In the middle, far from both ends.
        assert_eq!(wanted_load(5_000.0, page, upper, true, true), None);
        // Older messages well before the top is reached.
        assert_eq!(
            wanted_load(1_900.0, page, upper, true, true),
            Some(Load::Older)
        );
        assert_eq!(wanted_load(1_900.0, page, upper, false, true), None);
        // Newer messages two views above the bottom.
        assert_eq!(
            wanted_load(9_100.0, page, upper, true, true),
            Some(Load::Newer)
        );
        assert_eq!(wanted_load(9_100.0, page, upper, true, false), None);
        // Close to both ends, the older ones first, as long as there are any.
        assert_eq!(
            wanted_load(300.0, page, 1_200.0, true, true),
            Some(Load::Older)
        );
        assert_eq!(
            wanted_load(300.0, page, 1_200.0, false, true),
            Some(Load::Newer)
        );
    }

    #[test]
    fn scroll_down_always_ends_at_the_newest_message() {
        assert_eq!(scroll_down_move(true), ScrollDownMove::ScrollToBottom);
        assert_eq!(scroll_down_move(false), ScrollDownMove::ReopenAtNewest);
    }

    #[test]
    fn a_scroll_to_the_bottom_a_pixel_short_of_it_is_at_the_bottom() {
        // The end of a scroll to the bottom of 2182 pixels, a page of 492
        assert!(at_bottom(1690.0, 492.0, 2182.0));
        assert!(at_bottom(1689.0, 492.0, 2182.0));
        assert!(!at_bottom(1679.0, 492.0, 2182.0));
        // Halfway up, as a scroll of the user leaves it
        assert!(!at_bottom(845.0, 492.0, 2182.0));
    }

    #[test]
    fn a_scroll_up_by_the_user_ends_the_scroll_to_the_bottom() {
        // The scroll to the bottom reached 1689, a pixel short of it, and
        // the user scrolled halfway up.
        assert!(scrolled_away_from_auto_scroll(1689.0, 845.0, 492.0));
        // The list view corrects the heights of the rows on the way down.
        assert!(!scrolled_away_from_auto_scroll(1689.0, 1650.0, 492.0));
        assert!(!scrolled_away_from_auto_scroll(1479.0, 1690.0, 492.0));
    }

    /// The scroll-down button waits until the opened history is filled.
    #[test]
    fn the_scroll_down_button_waits_for_the_history_to_be_filled() {
        assert!(scroll_down_button_shown(false, false));
        assert!(!scroll_down_button_shown(false, true));
        assert!(!scroll_down_button_shown(true, false));
    }

    /// After a load, only the bottom of the newest messages hides the
    /// scroll-down button.
    #[test]
    fn only_the_bottom_of_the_newest_messages_is_sticky() {
        assert!(sticky_after_loading(true, true));
        assert!(!sticky_after_loading(true, false));
        assert!(!sticky_after_loading(false, true));
        assert!(!sticky_after_loading(false, false));
    }

    /// The bar is above the oldest incoming message after the last read one.
    #[test]
    fn new_messages_start_after_the_last_read_message() {
        let messages = [
            (14, false),
            (13, true),
            (12, false),
            (11, true),
            (10, false),
        ];
        assert_eq!(first_new_message_id(10, messages.into_iter()), 12);
        // Only own messages after it: nothing is new.
        assert_eq!(first_new_message_id(10, [(11, true)].into_iter()), 0);
        // The chat had no unread messages.
        assert_eq!(first_new_message_id(0, messages.into_iter()), 0);
    }

    /// The messages viewed in a forum topic are read in the topic, so that
    /// its unread count goes down; elsewhere TDLib guesses the source.
    #[test]
    fn messages_viewed_in_a_topic_are_read_in_the_topic() {
        assert!(matches!(
            view_source(true),
            Some(tdlib::enums::MessageSource::ForumTopicHistory)
        ));
        assert!(view_source(false).is_none());
    }

    /// Automatically the topics are on the left when there is room, and at
    /// the top otherwise; the other positions ignore the width.
    #[test]
    fn topics_bar_follows_the_setting_and_the_width() {
        assert_eq!(topics_bar_placement("auto", false), (true, false));
        assert_eq!(topics_bar_placement("auto", true), (false, true));
        assert_eq!(topics_bar_placement("left", true), (true, false));
        assert_eq!(topics_bar_placement("top", false), (false, true));
        assert_eq!(topics_bar_placement("hidden", false), (false, false));
        assert_eq!(topics_bar_placement("unknown", false), (true, false));
    }
}

/// The corner buttons follow the unread messages and mentions of the open
/// chat: the count on the scroll-down button, and the mention button, shown
/// with its count while there are unread mentions. They follow the chat
/// that is open, not the one before.
#[cfg(test)]
fn corner_buttons_gtk_check() {
    use crate::model::test_support::*;

    eprintln!("corner buttons: unread messages and mentions");
    isolated(|| {
        let session = session();
        add_user(&session, 42);
        add_user(&session, 43);
        let alice = add_private_chat(&session, 42, 42, "Alice");
        let bob = add_private_chat(&session, 43, 43, "Bob");
        let history = ChatHistory::new();
        history.set_chat(Some(&alice));
        // The history waits for TDLib, which is not there, to be filled; it
        // hides the scroll-down button until it is.
        assert_eq!(history.corner_buttons(), (false, 0, 0));
        history.imp().is_filling.set(false);
        // Away from the bottom, the scroll-down button is shown.
        history.set_sticky(false);
        history.update_scroll_down_button();
        assert_eq!(history.corner_buttons(), (true, 0, 0));

        let mentions = |chat_id: i64, count: i32| {
            session.handle_update(tdlib::enums::Update::ChatUnreadMentionCount(
                tdlib::types::UpdateChatUnreadMentionCount {
                    chat_id,
                    unread_mention_count: count,
                },
            ));
        };
        let read_inbox = |chat_id: i64, unread_count: i32| {
            session.handle_update(tdlib::enums::Update::ChatReadInbox(
                tdlib::types::UpdateChatReadInbox {
                    chat_id,
                    last_read_inbox_message_id: 0,
                    unread_count,
                },
            ));
        };

        read_inbox(42, 137);
        mentions(42, 2);
        assert_eq!(history.corner_buttons(), (true, 137, 2));
        assert!(history.imp().mention_corner.is_visible());

        // Read: the mention button goes away.
        mentions(42, 0);
        assert_eq!(history.corner_buttons(), (true, 137, 0));
        assert!(!history.imp().mention_corner.is_visible());

        // Another chat: its counts, not those of the one before.
        history.set_chat(Some(&bob));
        history.set_sticky(false);
        assert_eq!(history.corner_buttons(), (true, 0, 0));
        mentions(42, 5);
        read_inbox(42, 3);
        assert_eq!(history.corner_buttons(), (true, 0, 0));
        mentions(43, 1);
        assert_eq!(history.corner_buttons(), (true, 0, 1));

        // At the bottom, only the scroll-down button is hidden.
        history.set_sticky(true);
        assert_eq!(history.corner_buttons(), (false, 0, 1));

        history.set_chat(None);
    });
}

/// The background shows the ghosts while ghost mode is on, and the usual
/// pattern again once it is off; the history is off without a setting.
#[cfg(test)]
fn ghost_background_gtk_check() {
    use crate::model::test_support::*;

    eprintln!("ghost mode: the background shows ghosts");
    isolated(|| {
        let history = ChatHistory::new();
        let background = &history.imp().background;
        assert!(!history.ghost_mode());
        assert!(!background.is_ghost());
        assert!(!background.has_css_class("ghost"));

        history.set_property("ghost-mode", true);
        assert!(history.ghost_mode());
        assert!(background.has_css_class("ghost"));

        // Turned on twice, it is still on; turned off, the ghosts go away.
        history.set_ghost_mode(true);
        assert!(background.is_ghost());
        history.set_property("ghost-mode", false);
        assert!(!history.ghost_mode());
        assert!(!background.has_css_class("ghost"));

        // A widget that follows the setting through a binding.
        let source = gtk::Switch::new();
        source
            .bind_property("active", &history, "ghost-mode")
            .sync_create()
            .build();
        source.set_active(true);
        assert!(background.is_ghost());
        source.set_active(false);
        assert!(!background.is_ghost());
    });
}

/// Checks of the selection mode (header, action bar, albums, copy) that need
/// GTK, see `ui::tests`.
#[cfg(test)]
pub(crate) fn selection_gtk_check() {
    use crate::model::test_support::*;

    selection_actions_gtk_check();

    eprintln!("selection mode: forward is enabled only while selecting");
    isolated(|| {
        let session = session();
        add_user(&session, 42);
        let chat = add_private_chat(&session, 42, 42, "Alice");
        let history = ChatHistory::new();
        history.set_chat(Some(&chat));
        new_message(&session, message(42, 1, DAY, 0, text("one")));
        // The sensitivity of an action button is only tracked in a window.
        let window = gtk::Window::new();
        window.set_child(Some(&history));

        let forward = &history.imp().forward_selected_button;
        assert!(!forward.is_sensitive());
        history
            .activate_action("chat-history.toggle-selection", Some(&1i64.to_variant()))
            .unwrap();
        assert!(forward.is_sensitive());
        history.selection().clear();
        assert!(!forward.is_sensitive());

        window.set_child(gtk::Widget::NONE);
    });

    isolated(|| {
        let session = session();
        add_user(&session, 42);
        let chat = add_private_chat(&session, 42, 42, "Alice");
        let history = ChatHistory::new();
        history.set_chat(Some(&chat));
        for id in 1..=3 {
            new_message(
                &session,
                message(42, id, DAY + id as i32 * 60, 0, text(&format!("text {id}"))),
            );
        }
        let imp = history.imp();
        let toggle = |id: i64| {
            history
                .activate_action("chat-history.toggle-selection", Some(&id.to_variant()))
                .unwrap()
        };
        let stack_page = |stack: &gtk::Stack| stack.visible_child_name().unwrap().to_string();

        eprintln!("selection mode: header, action bar and reply visibility");
        assert_eq!(stack_page(&imp.header_stack), "normal");
        assert_eq!(stack_page(&imp.bottom_stack), "composer");
        toggle(1);
        assert_eq!(stack_page(&imp.header_stack), "selection");
        assert_eq!(imp.selection_title.title(), "1 selected");
        assert_eq!(stack_page(&imp.bottom_stack), "selection");
        assert!(imp.reply_selected_button.is_visible());
        toggle(2);
        assert_eq!(imp.selection_title.title(), "2 selected");
        assert!(!imp.reply_selected_button.is_visible());
        history
            .activate_action("chat-history.cancel-selection", None)
            .unwrap();
        assert!(!history.selection().active());
        assert_eq!(stack_page(&imp.header_stack), "normal");
        assert_eq!(stack_page(&imp.bottom_stack), "composer");

        // Deselecting the last selected message leaves the mode.
        toggle(3);
        assert!(history.selection().active());
        toggle(3);
        assert!(!history.selection().active());
        assert_eq!(stack_page(&imp.bottom_stack), "composer");

        eprintln!("selection mode: copy");
        toggle(1);
        toggle(3);
        let copied = history.copy_selected();
        let lines: Vec<_> = copied.lines().collect();
        assert_eq!(lines.len(), 2, "{copied:?}");
        for (line, id) in lines.iter().zip([1, 3]) {
            let b = line.as_bytes();
            assert!(
                b[0] == b'[' && b[3] == b':' && b[6] == b']' && b[7] == b' ',
                "[HH:MM] prefix: {copied:?}"
            );
            assert!(line.ends_with(&format!(": text {id}")), "{copied:?}");
        }
        assert!(!history.selection().active(), "copying leaves the mode");
        toggle(2);
        assert_eq!(history.copy_selected(), "text 2");

        eprintln!("selection mode: album rows select all members");
        for id in 10..=11 {
            new_message(&session, message(42, id, DAY + 600, 77, photo("")));
        }
        toggle(10);
        assert_eq!(history.selection().ids(), [10, 11]);
        toggle(10);
        assert!(!history.selection().active());

        eprintln!("selection mode: the Select item of the message menu");
        assert!(menu_has_action(
            history.message_menu().menu_model().as_ref().unwrap(),
            "message-row.select"
        ));
        let row = ui::MessageRow::new(chat.message(1).unwrap().upcast_ref());
        row.set_parent(&history);
        row.activate_action("message-row.select", None).unwrap();
        assert_eq!(history.selection().ids(), [1]);
        row.activate_action("message-row.select", None).unwrap();
        assert!(!history.selection().active());
        row.unparent();

        // The real wiring of a row of the list view: `set_item` and the
        // `changed` connection made while the row is mapped.
        eprintln!("selection mode: mapped rows follow the selection and recycling");
        let window = gtk::Window::new();
        window.set_child(Some(&history));
        window.present();
        let context = glib::MainContext::default();
        for _ in 0..200 {
            if history.is_mapped() {
                break;
            }
            context.iteration(false);
        }
        assert!(history.is_mapped(), "the history is shown");

        let item = |id: i64| {
            model::ChatHistoryItem::for_message(chat.message(id).unwrap()).upcast::<glib::Object>()
        };
        let history_row = ui::ChatHistoryRow::new();
        history_row.set_parent(&history);
        history_row.set_item(Some(item(1)));
        assert!(history_row.is_mapped());
        let message_row = history_row
            .child()
            .and_downcast::<ui::MessageRow>()
            .unwrap();
        let checked = || message_row.has_css_class("selected-message");
        let check_shown = || message_row.first_child().is_some_and(|c| c.is_visible());

        assert!(!check_shown() && !checked());
        // Selecting reaches the mapped row through its `changed` connection.
        toggle(1);
        assert!(check_shown() && checked(), "selected row is checked");
        // The list view recycles the row for another message.
        history_row.set_item(Some(item(2)));
        assert!(check_shown() && !checked(), "recycled row is unchecked");
        history_row.set_item(Some(item(1)));
        assert!(checked(), "recycled back to the selected message");
        toggle(1);
        assert!(!check_shown() && !checked(), "leaving the mode clears it");

        eprintln!("selection mode: only the single selected message gets a text view");
        let second_row = ui::ChatHistoryRow::new();
        second_row.set_parent(&history);
        second_row.set_item(Some(item(2)));
        let message_row_2 = second_row.child().and_downcast::<ui::MessageRow>().unwrap();
        let has_view = |row: &ui::MessageRow| row.active_text_view().is_some();
        assert!(!has_view(&message_row) && !has_view(&message_row_2));
        toggle(1);
        assert!(has_view(&message_row) && !has_view(&message_row_2));

        // Copy takes the selected part of the text, if there is one
        let buffer = message_row.active_text_view().unwrap().buffer();
        buffer.select_range(&buffer.iter_at_offset(0), &buffer.iter_at_offset(4));
        assert_eq!(history.copy_selected(), "text");
        assert!(!has_view(&message_row), "copying leaves the mode");

        toggle(1);
        assert!(has_view(&message_row));
        assert_eq!(history.copy_selected(), "text 1", "no part selected");

        toggle(1);
        toggle(2);
        assert!(!has_view(&message_row) && !has_view(&message_row_2));
        toggle(1);
        assert!(!has_view(&message_row) && has_view(&message_row_2));
        history
            .activate_action("chat-history.cancel-selection", None)
            .unwrap();
        assert!(!has_view(&message_row) && !has_view(&message_row_2));

        second_row.unparent();
        history_row.unparent();
        window.set_child(None::<&gtk::Widget>);
        window.destroy();
    });
}

/// The first descendant of `widget` of type `T` that matches `wanted`.
#[cfg(test)]
fn find_descendant<T: IsA<gtk::Widget>>(
    widget: &gtk::Widget,
    wanted: &dyn Fn(&T) -> bool,
) -> Option<T> {
    if let Some(found) = widget.downcast_ref::<T>().filter(|found| wanted(found)) {
        return Some(found.clone());
    }
    let mut child = widget.first_child();
    while let Some(child_) = child {
        if let Some(found) = find_descendant(&child_, wanted) {
            return Some(found);
        }
        child = child_.next_sibling();
    }
    None
}

/// A tap on a message opens its menu with the row of reactions, see
/// `MessageBase`.
#[cfg(test)]
fn message_tap_gtk_check() {
    use gtk::graphene;

    use crate::model::test_support::*;

    eprintln!("message menu: a tap opens it, except on buttons and while selecting");
    isolated(|| {
        let session = session();
        add_user(&session, 42);
        let chat = add_private_chat(&session, 42, 42, "Alice");
        let history = ChatHistory::new();
        history.set_chat(Some(&chat));

        let reaction = |r#type, total_count| tdlib::types::MessageReaction {
            r#type,
            total_count,
            is_chosen: false,
            used_sender_id: None,
            recent_sender_ids: vec![],
        };
        let mut tapped = message(42, 1, DAY, 0, text("tap me"));
        tapped.interaction_info = Some(tdlib::types::MessageInteractionInfo {
            view_count: 0,
            forward_count: 0,
            reply_info: None,
            reactions: Some(tdlib::types::MessageReactions {
                reactions: vec![
                    reaction(model::reaction_type_from_key("👍"), 2),
                    reaction(tdlib::enums::ReactionType::Paid, 137),
                ],
                are_tags: false,
                paid_reactors: vec![],
                can_get_added_reactions: false,
            }),
        });
        new_message(&session, tapped);

        let window = gtk::Window::new();
        window.set_child(Some(&history));
        window.present();
        let context = glib::MainContext::default();
        for _ in 0..200 {
            if history.is_mapped() {
                break;
            }
            context.iteration(false);
        }
        assert!(history.is_mapped(), "the history is shown");

        let history_row = ui::ChatHistoryRow::new();
        history_row.set_parent(&history);
        history_row.set_item(Some(
            model::ChatHistoryItem::for_message(chat.message(1).unwrap()).upcast(),
        ));
        let (_, height, _, _) = history_row.measure(gtk::Orientation::Vertical, 360);
        history_row.size_allocate(&gtk::gdk::Rectangle::new(0, 0, 360, height), -1);

        let base = find_descendant::<ui::MessageBase>(history_row.upcast_ref(), &|_| true)
            .expect("the message widget");
        let tap = base
            .observe_controllers()
            .snapshot()
            .into_iter()
            .filter_map(|c| c.downcast::<gtk::GestureClick>().ok())
            .find(|click| click.is_touch_only())
            .expect("the tap gesture");
        let tap_at = |widget: &gtk::Widget, n_press: i32| {
            let center =
                graphene::Point::new(widget.width() as f32 / 2.0, widget.height() as f32 / 2.0);
            let point = widget.compute_point(&base, &center).unwrap();
            tap.emit_by_name::<()>(
                "released",
                &[&n_press, &(point.x() as f64), &(point.y() as f64)],
            );
        };
        let label = find_descendant::<gtk::Label>(base.upcast_ref(), &|label| {
            label.text().contains("tap me")
        })
        .expect("the text of the message");
        let chip = |paid: bool| {
            find_descendant::<gtk::Button>(base.upcast_ref(), &|button| {
                button.has_css_class("reaction-chip") && button.has_css_class("paid") == paid
            })
            .expect("a reaction chip")
        };
        let menu = history.message_menu();

        tap_at(label.upcast_ref(), 1);
        assert!(menu.is_visible(), "a tap on the text opens the menu");
        assert_eq!(
            history.quick_reactions().message().map(|m| m.id()),
            Some(1),
            "the reactions of the tapped message"
        );
        menu.popdown();

        tap_at(chip(false).upcast_ref(), 1);
        assert!(!menu.is_visible(), "a tap on a reaction only reacts");

        // The paid chip only shows the stars, a tap goes to the message.
        tap_at(chip(true).upcast_ref(), 1);
        assert!(
            menu.is_visible(),
            "a tap on the paid reaction opens the menu"
        );
        menu.popdown();

        tap_at(label.upcast_ref(), 2);
        assert!(
            !menu.is_visible(),
            "the second tap of a double tap does not"
        );

        history
            .activate_action("chat-history.toggle-selection", Some(&1i64.to_variant()))
            .unwrap();
        tap_at(label.upcast_ref(), 1);
        assert!(!menu.is_visible(), "a tap selects in the selection mode");
        history.selection().clear();

        history_row.unparent();
        window.set_child(None::<&gtk::Widget>);
        window.destroy();
    });
}

/// Escape, Reply, Forward and the delete response of the selection mode.
#[cfg(test)]
fn selection_actions_gtk_check() {
    use crate::model::test_support::*;

    let wait_until = |condition: &dyn Fn() -> bool| {
        let context = glib::MainContext::default();
        for _ in 0..200 {
            if condition() {
                return;
            }
            context.iteration(false);
        }
        panic!("timed out");
    };

    eprintln!("selection mode: Escape leaves it, and only while it is on");
    isolated(|| {
        let session = session();
        add_user(&session, 42);
        let chat = add_private_chat(&session, 42, 42, "Alice");
        let history = ChatHistory::new();
        history.set_chat(Some(&chat));
        new_message(&session, message(42, 1, DAY, 0, text("one")));

        let escape =
            gtk::KeyvalTrigger::new(gtk::gdk::Key::Escape, gtk::gdk::ModifierType::empty());
        let bound_to_escape = history
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(|controller| controller.ok()?.downcast::<gtk::ShortcutController>().ok())
            .flat_map(|controller| {
                (0..controller.n_items())
                    .filter_map(|i| controller.item(i)?.downcast::<gtk::Shortcut>().ok())
                    .collect::<Vec<_>>()
            })
            .find(|shortcut| shortcut.trigger().is_some_and(|t| t.equal(&escape)))
            .expect("a shortcut for Escape");
        assert_eq!(
            bound_to_escape
                .action()
                .and_downcast::<gtk::NamedAction>()
                .unwrap()
                .action_name(),
            "chat-history.cancel-selection"
        );

        // A disabled action does not consume Escape, which falls through to
        // what is below (closing a dialog, the media viewer, ...). The
        // sensitivity of a button tracks the action, in a window.
        let window = gtk::Window::new();
        window.set_child(Some(&history));
        let cancel_enabled =
            || action_enabled(history.upcast_ref(), "chat-history.cancel-selection");
        assert!(!cancel_enabled(), "disabled without a selection");
        history
            .activate_action("chat-history.toggle-selection", Some(&1i64.to_variant()))
            .unwrap();
        assert!(cancel_enabled());
        history.imp().is_picking_chat.set(true);
        history.update_selection_ui();
        assert!(!cancel_enabled(), "disabled behind the chat picker");
        history.imp().is_picking_chat.set(false);
        history.update_selection_ui();
        assert!(cancel_enabled());
        history
            .activate_action("chat-history.cancel-selection", None)
            .unwrap();
        assert!(!history.selection().active());
        window.set_child(gtk::Widget::NONE);
    });

    eprintln!("selection mode: Reply needs a chat that can be written to");
    isolated(|| {
        let session = session();
        add_user(&session, 42);
        let private = add_private_chat(&session, 42, 42, "Alice");
        let left = add_basic_group_chat(&session, 50, 5, tdlib::enums::ChatMemberStatus::Left);
        let history = ChatHistory::new();
        history.set_chat(Some(&left));
        new_message(&session, message(50, 1, DAY, 0, text("in a group")));
        let toggle = |id: i64| {
            history
                .activate_action("chat-history.toggle-selection", Some(&id.to_variant()))
                .unwrap()
        };
        let window = gtk::Window::new();
        window.set_child(Some(&history));
        let reply = &history.imp().reply_selected_button;
        // The window is not shown, so only the own flag tells.
        let visible = || reply.property::<bool>("visible");
        toggle(1);
        assert!(visible());
        assert!(
            !reply.is_sensitive(),
            "can't reply in a group the user left"
        );

        history.set_chat(Some(&private));
        new_message(&session, message(42, 2, DAY, 0, text("in a chat")));
        toggle(2);
        assert!(visible());
        assert!(reply.is_sensitive());
        window.set_child(gtk::Widget::NONE);
    });

    eprintln!("selection mode: Forward refuses, guards and cancels");
    isolated(|| {
        let session = session();
        add_user(&session, 42);
        let chat = add_private_chat(&session, 42, 42, "Alice");
        let history = ChatHistory::new();
        history.set_chat(Some(&chat));
        for id in 1..=2 {
            new_message(&session, message(42, id, DAY + id as i32, 0, text("text")));
        }
        // The picker is a dialog of a window.
        let window = adw::Window::new();
        window.set_content(Some(&history));
        window.present();
        wait_until(&|| history.is_mapped());

        for id in 1..=2i64 {
            history
                .activate_action("chat-history.toggle-selection", Some(&id.to_variant()))
                .unwrap();
        }
        let cancel_enabled =
            || action_enabled(history.upcast_ref(), "chat-history.cancel-selection");

        // The properties of the test session never load (the client does not
        // answer), they are set by hand.
        let messages = history.selection().messages();
        let ids = history.selection().message_ids();
        let offer = || {
            // What `forward_selected` does before it asks TDLib
            history.imp().is_picking_chat.set(true);
            history.update_selection_ui();
            history.offer_forwarding(chat.clone(), messages.clone(), ids.clone());
        };
        messages[0].set_can_be_forwarded(true);
        messages[1].set_can_be_forwarded(false);
        offer();
        assert!(
            !history.imp().is_picking_chat.get(),
            "a message that can't be forwarded refuses the picker"
        );
        assert_eq!(window.dialogs().n_items(), 0);
        assert_eq!(history.selection().ids(), [1, 2], "the selection stays");
        assert!(cancel_enabled());

        messages[1].set_can_be_forwarded(true);
        offer();
        assert!(history.imp().is_picking_chat.get());
        assert_eq!(window.dialogs().n_items(), 1);
        assert!(!cancel_enabled(), "Escape belongs to the picker");

        let dialog = window.visible_dialog().unwrap();
        dialog.force_close();
        wait_until(&|| !history.imp().is_picking_chat.get());
        assert!(history.selection().active(), "closing the picker keeps it");
        assert!(cancel_enabled());

        // Activating Forward again while TDLib is still asked about the
        // properties (here: forever) must not queue a second picker, and
        // must not give Escape back.
        let pending = || {
            utils::spawn(clone!(
                #[weak]
                history,
                async move { history.forward_selected().await }
            ))
        };
        pending();
        // The spawned future runs on the context that `isolated` pushed.
        let context = glib::MainContext::ref_thread_default();
        for _ in 0..50 {
            context.iteration(false);
        }
        assert!(history.imp().is_picking_chat.get(), "set before the await");
        assert!(!cancel_enabled());
        pending();
        for _ in 0..50 {
            context.iteration(false);
        }
        assert!(!cancel_enabled());
        assert_eq!(window.dialogs().n_items(), 0);

        window.set_content(gtk::Widget::NONE);
        window.destroy();
    });

    eprintln!("forward of one message: its selection ends with the chat picker");
    isolated(|| {
        let session = session();
        add_user(&session, 42);
        let chat = add_private_chat(&session, 42, 42, "Alice");
        let history = ChatHistory::new();
        history.set_chat(Some(&chat));
        for id in 1..=2 {
            new_message(&session, message(42, id, DAY + id as i32, 0, text("text")));
        }
        let window = adw::Window::new();
        window.set_content(Some(&history));
        window.present();
        wait_until(&|| history.is_mapped());
        let context = glib::MainContext::ref_thread_default();
        let imp = history.imp();

        let toggle = |id: i64| {
            history
                .activate_action("chat-history.toggle-selection", Some(&id.to_variant()))
                .unwrap()
        };
        // What `forward_message` does before it asks TDLib
        let select_to_forward = || {
            toggle(2);
            imp.is_picking_chat.set(true);
            imp.is_forwarding_single.set(true);
            history.update_selection_ui();
        };

        // What "Forward" of the menu of a message activates. The test
        // session knows nothing of the message, so it can't be forwarded.
        history
            .activate_action("chat-history.forward-message", Some(&2i64.to_variant()))
            .unwrap();
        wait_until(&|| !imp.is_picking_chat.get() && !imp.is_forwarding_single.get());
        assert!(!history.selection().active(), "refused: no selection left");
        assert_eq!(window.dialogs().n_items(), 0);

        // The same with the answer of TDLib set by hand
        select_to_forward();
        let messages = history.selection().messages();
        messages[0].set_can_be_forwarded(false);
        history.offer_forwarding(chat.clone(), messages.clone(), vec![2]);
        assert!(!history.selection().active(), "refused: no selection left");
        assert!(!imp.is_forwarding_single.get());
        assert_eq!(window.dialogs().n_items(), 0);

        // It can: the picker opens, and closing it leaves the selection mode.
        messages[0].set_can_be_forwarded(true);
        select_to_forward();
        history.offer_forwarding(chat.clone(), messages, vec![2]);
        assert_eq!(window.dialogs().n_items(), 1);
        assert_eq!(history.selection().ids(), [2], "selected behind the picker");
        window.visible_dialog().unwrap().force_close();
        wait_until(&|| !imp.is_picking_chat.get());
        assert!(!history.selection().active(), "closing the picker ends it");

        // While selecting, the selection is forwarded, not one message.
        toggle(1);
        history
            .activate_action("chat-history.forward-message", Some(&2i64.to_variant()))
            .unwrap();
        for _ in 0..50 {
            context.iteration(false);
        }
        assert_eq!(history.selection().ids(), [1]);
        assert!(!imp.is_picking_chat.get());

        window.set_content(gtk::Widget::NONE);
        window.destroy();
    });

    eprintln!("selection mode: delete follows the choice for the same selection");
    isolated(|| {
        let session = session();
        add_user(&session, 42);
        let chat = add_private_chat(&session, 42, 42, "Alice");
        let history = ChatHistory::new();
        history.set_chat(Some(&chat));
        for id in 1..=2 {
            new_message(&session, message(42, id, DAY + id as i32, 0, text("text")));
        }
        let toggle = |id: i64| {
            history
                .activate_action("chat-history.toggle-selection", Some(&id.to_variant()))
                .unwrap()
        };
        toggle(1);
        let asked_about = history.selection().message_ids();
        toggle(2);

        history.delete_after_response("me", &asked_about);
        assert_eq!(
            history.selection().ids(),
            [1, 2],
            "the answer is about another selection"
        );
        history.delete_after_response("cancel", &[1, 2]);
        assert_eq!(history.selection().ids(), [1, 2], "cancelled");
        history.delete_after_response("everyone", &[1, 2]);
        assert!(!history.selection().active(), "deleted, mode left");
    });
}

/// Whether the button of the action is sensitive, which follows the state of
/// the action while the widget is in a window.
#[cfg(test)]
fn action_enabled(widget: &gtk::Widget, action: &str) -> bool {
    fn find(widget: &gtk::Widget, action: &str) -> Option<gtk::Widget> {
        if widget
            .dynamic_cast_ref::<gtk::Actionable>()
            .and_then(|a| a.action_name())
            .is_some_and(|name| name == action)
        {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(child_) = child {
            if let Some(found) = find(&child_, action) {
                return Some(found);
            }
            child = child_.next_sibling();
        }
        None
    }
    find(widget, action)
        .unwrap_or_else(|| panic!("a button for {action}"))
        .is_sensitive()
}

/// Ghost mode of one contact: offered in private and secret chats only, shown
/// as the global one, and gone in the chat of somebody else.
#[cfg(test)]
fn contact_ghost_mode_gtk_check() {
    use crate::model::test_support::*;

    eprintln!("ghost mode of a contact: only their chat");
    isolated(|| {
        let session = session();
        add_user(&session, 42);
        add_user(&session, 43);
        let alice = add_private_chat(&session, 42, 42, "Alice");
        let bob = add_private_chat(&session, 43, 43, "Bob");
        let group = add_basic_group_chat(
            &session,
            -137,
            137,
            tdlib::enums::ChatMemberStatus::Member(Default::default()),
        );

        let history = ChatHistory::new();
        let imp = history.imp();
        let toggle = || {
            gtk::prelude::WidgetExt::activate_action(&history, "chat-history.ghost-contact", None)
        };

        history.set_chat(Some(&alice));
        assert!(imp.contact_ghost_button.get_visible());
        assert!(!history.is_ghost());
        toggle().unwrap();
        assert!(history.contact_ghost_mode() && history.is_ghost());
        assert!(!history.ghost_mode());
        assert!(imp.background.is_ghost());

        // On a phone the button leaves the header, and the mode stays on.
        history.set_narrow(true);
        assert!(!imp.contact_ghost_button.get_visible());
        assert!(history.is_ghost());
        history.set_narrow(false);
        assert!(imp.contact_ghost_button.get_visible());

        // The global mode going off does not turn off that of the contact.
        history.set_ghost_mode(true);
        history.set_ghost_mode(false);
        assert!(imp.background.is_ghost());
        toggle().unwrap();
        assert!(!history.is_ghost() && !imp.background.is_ghost());

        // The other contact is not concerned.
        toggle().unwrap();
        history.set_chat(Some(&bob));
        assert!(imp.contact_ghost_button.get_visible());
        assert!(!history.is_ghost() && !imp.background.is_ghost());

        // A group has no single contact.
        history.set_chat(Some(&group));
        assert!(!imp.contact_ghost_button.get_visible());
        history.set_contact_ghost_mode(true);
        assert!(!history.is_ghost());

        history.set_chat(None);
    });
}
