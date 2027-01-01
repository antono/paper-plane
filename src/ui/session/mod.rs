mod audio_player_bar;
mod contacts_window;
mod content;
mod new_chat_dialog;
mod playback_manager;
#[cfg_attr(not(feature = "player"), path = "player_stream_stub.rs")]
mod player_stream;
mod preferences_dialog;
mod row;
mod sidebar;
mod sidebar_resize;
mod switcher;

use std::cell::OnceCell;
use std::rc::Rc;
use std::sync::OnceLock;

use adw::prelude::*;
use adw::subclass::prelude::*;
use glib::clone;
use gtk::glib;
use gtk::CompositeTemplate;

pub(crate) use self::audio_player_bar::AudioPlayerBar;
pub(crate) use self::contacts_window::ContactsWindow;
pub(crate) use self::contacts_window::Row as ContactRow;
pub(crate) use self::content::gift_tile;
pub(crate) use self::content::message_contents;
pub(crate) use self::content::show_gift_details;
pub(crate) use self::content::telegram_link;
pub(crate) use self::content::Background;
pub(crate) use self::content::ChatActionBar;
pub(crate) use self::content::ChatHistory;
pub(crate) use self::content::ChatHistoryRow;
pub(crate) use self::content::ChatInfoWindow;
pub(crate) use self::content::ChatPickerDialog;
pub(crate) use self::content::ChatSearch;
pub(crate) use self::content::Content;
pub(crate) use self::content::EventRow;
pub(crate) use self::content::ForumTopicsBar;
pub(crate) use self::content::ForumTopicsView;
pub(crate) use self::content::GiftInfo;
pub(crate) use self::content::GiftPicture;
pub(crate) use self::content::MediaAlbumGrid;
pub(crate) use self::content::MediaDownloadButton;
pub(crate) use self::content::MediaPhotoTile;
pub(crate) use self::content::MediaPicture;
pub(crate) use self::content::MediaThumbnail;
pub(crate) use self::content::MediaVideoTile;
pub(crate) use self::content::MediaViewer;
pub(crate) use self::content::MessageBase;
pub(crate) use self::content::MessageBaseExt;
pub(crate) use self::content::MessageBaseImpl;
pub(crate) use self::content::MessageBubble;
pub(crate) use self::content::MessageDocument;
pub(crate) use self::content::MessageDocumentStatusIndicator;
pub(crate) use self::content::MessageGift;
pub(crate) use self::content::MessageIndicators;
pub(crate) use self::content::MessageLabel;
pub(crate) use self::content::MessageLocation;
pub(crate) use self::content::MessageMediaAlbum;
pub(crate) use self::content::MessagePhoto;
pub(crate) use self::content::MessagePoll;
pub(crate) use self::content::MessageReactions;
pub(crate) use self::content::MessageReply;
pub(crate) use self::content::MessageRow;
pub(crate) use self::content::MessageSelection;
pub(crate) use self::content::MessageSticker;
pub(crate) use self::content::MessageText;
pub(crate) use self::content::MessageVenue;
pub(crate) use self::content::MessageVideo;
pub(crate) use self::content::MessageVoiceNote;
pub(crate) use self::content::PinnedBar;
pub(crate) use self::content::QuickReactions;
pub(crate) use self::content::ReactionsChooser;
pub(crate) use self::content::SendFile;
pub(crate) use self::content::SendMediaWindow;
pub(crate) use self::content::ViewerEntry;
pub(crate) use self::content::ViewerItem;
pub(crate) use self::new_chat_dialog::NewChatDialog;
pub(crate) use self::new_chat_dialog::NewChatKind;
use self::playback_manager::PlaybackManager;
pub(crate) use self::player_stream::decode_video_frame;
pub(crate) use self::preferences_dialog::PreferencesDialog;
pub(crate) use self::row::Row;
pub(crate) use self::sidebar::Avatar as SidebarAvatar;
pub(crate) use self::sidebar::ChatFolderBar as SidebarChatFolderBar;
pub(crate) use self::sidebar::ChatFolderEditDialog;
pub(crate) use self::sidebar::ChatFolderIcon as SidebarChatFolderIcon;
pub(crate) use self::sidebar::ChatFolderRow as SidebarChatFolderRow;
pub(crate) use self::sidebar::ChatFolderSelection as SidebarChatFolderSelection;
pub(crate) use self::sidebar::ChatList as SidebarChatList;
pub(crate) use self::sidebar::MiniThumbnail as SidebarMiniThumbnail;
pub(crate) use self::sidebar::Row as SidebarRow;
pub(crate) use self::sidebar::Search as SidebarSearch;
pub(crate) use self::sidebar::SearchItemRow as SidebarSearchItemRow;
pub(crate) use self::sidebar::SearchRow as SidebarSearchRow;
pub(crate) use self::sidebar::SearchSection as SidebarSearchSection;
pub(crate) use self::sidebar::SearchSectionRow as SidebarSearchSectionRow;
pub(crate) use self::sidebar::SearchSectionType as SidebarSearchSectionType;
pub(crate) use self::sidebar::Selection as SidebarSelection;
pub(crate) use self::sidebar::Sidebar;
pub(crate) use self::switcher::Switcher;
use crate::hotkeys;
use crate::model;
use crate::types::ChatId;
use crate::ui;
use crate::utils;

mod imp {

    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/session/mod.ui")]
    pub(crate) struct Session {
        pub(super) model: glib::WeakRef<model::ClientStateSession>,
        #[template_child]
        pub(super) split_view: TemplateChild<adw::NavigationSplitView>,
        #[template_child]
        pub(super) sidebar: TemplateChild<ui::Sidebar>,
        #[template_child]
        pub(super) sidebar_handle: TemplateChild<gtk::Box>,
        pub(super) sidebar_resizer: OnceCell<Rc<sidebar_resize::SidebarResizer>>,
        #[template_child]
        pub(super) content: TemplateChild<ui::Content>,
        #[template_child]
        pub(super) media_viewer: TemplateChild<ui::MediaViewer>,
        /// The shared playback engine, owning the single media stream
        /// used for playback across the session.
        pub(super) playback_manager: OnceCell<PlaybackManager>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Session {
        const NAME: &'static str = "Session";
        type Type = super::Session;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();

            klass.install_action("session.show-preferences", None, move |session, _, _| {
                ui::PreferencesDialog::from(session).present(
                    session
                        .root()
                        .and_then(|r| r.downcast::<gtk::Window>().ok())
                        .as_ref(),
                );
            });
            klass.install_action("session.show-contacts", None, move |widget, _, _| {
                let parent = widget.root().and_then(|r| r.downcast().ok());
                let contacts = ui::ContactsWindow::new(parent.as_ref(), widget.clone());

                contacts.connect_contact_activated(clone!(
                    #[weak]
                    widget,
                    move |_, user_id| {
                        // As a tap on a row of the chat list: on a phone,
                        // the chat is shown instead of the list.
                        widget.open_chat(user_id);
                    }
                ));

                contacts.present();
            });

            klass.install_action("session.new-group", None, |widget, _, _| {
                widget.show_new_chat_dialog(ui::NewChatKind::Group);
            });
            klass.install_action("session.new-channel", None, |widget, _, _| {
                widget.show_new_chat_dialog(ui::NewChatKind::Channel);
            });

            klass.install_action("session.begin-chats-search", None, |widget, _, _| {
                widget.begin_chats_search();
            });
            klass.install_action("session.paste", None, move |widget, _, _| {
                widget.handle_paste_action();
            });
            klass.install_action("session.open-saved-messages", None, |widget, _, _| {
                if let Some(model) = widget.model() {
                    widget.open_chat(model.me_().id());
                }
            });
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for Session {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                vec![
                    glib::ParamSpecObject::builder::<model::ClientStateSession>("model")
                        .construct_only()
                        .build(),
                ]
            })
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
                "model" => self.model.set(value.get().unwrap()),
                _ => unimplemented!(),
            }
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "model" => self.obj().model().to_value(),
                _ => unimplemented!(),
            }
        }

        fn constructed(&self) {
            self.parent_constructed();

            let obj = &*self.obj();
            // Before the focused widget, so that a text view does not take
            // Ctrl+Tab; only with the focus in this session (an account).
            for (group, capture) in [
                (hotkeys::Group::Session, true),
                (hotkeys::Group::SessionLocal, false),
            ] {
                hotkeys::attach(
                    obj,
                    group,
                    capture,
                    gtk::ShortcutScope::Local,
                    clone!(
                        #[weak]
                        obj,
                        #[upgrade_or]
                        false,
                        move |action, arg| obj.handle_hotkey(action, arg)
                    ),
                );
            }

            let resizer = sidebar_resize::SidebarResizer::attach(
                &self.split_view,
                &*self.sidebar_handle,
                &utils::PaperPlaneSettings::default(),
            );
            let _ = self.sidebar_resizer.set(resizer);

            // Going back (the edge swipe on a phone, where Escape does not
            // exist) leaves the selection mode, which would otherwise outlive
            // the page: reopening the same chat does not reset it.
            let content = self.content.get().downgrade();
            self.split_view
                .connect_show_content_notify(move |split_view| {
                    if let (false, Some(content)) = (split_view.shows_content(), content.upgrade())
                    {
                        content.clear_selection();
                        content.end_chat_search();
                    }
                    drop_hidden_focus(split_view);
                });
            // As when a phone is turned upright.
            self.split_view.connect_collapsed_notify(drop_hidden_focus);
        }
    }

    impl WidgetImpl for Session {}
    impl BinImpl for Session {}
}

glib::wrapper! {
    pub(crate) struct Session(ObjectSubclass<imp::Session>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl From<&model::ClientStateSession> for Session {
    fn from(model: &model::ClientStateSession) -> Self {
        glib::Object::builder().property("model", model).build()
    }
}

impl Session {
    pub(crate) fn model(&self) -> Option<model::ClientStateSession> {
        self.imp().model.upgrade()
    }

    /// The shared playback engine of the session.
    pub(crate) fn playback_manager(&self) -> &PlaybackManager {
        self.imp()
            .playback_manager
            .get_or_init(PlaybackManager::new)
    }

    pub(crate) fn select_chat(&self, id: ChatId) {
        self.select_chat_and_show(id, false);
    }

    /// Selects the chat `id` and shows it, also where the chat list and the
    /// chat are not side by side (on a phone), as a tap on its row does.
    pub(crate) fn open_chat(&self, id: ChatId) {
        self.select_chat_and_show(id, true);
    }

    /// Selects the chat `id`, creating the private chat of the user `id` if
    /// there is none yet, and shows it if `show`.
    fn select_chat_and_show(&self, id: ChatId, show: bool) {
        match self.model().unwrap().try_chat(id) {
            Some(chat) => self.set_selected_chat(&chat, show),
            None => utils::spawn(clone!(
                #[weak(rename_to = obj)]
                self,
                async move {
                    match tdlib::functions::create_private_chat(
                        id,
                        true,
                        obj.model().unwrap().client_().id(),
                    )
                    .await
                    {
                        Ok(tdlib::enums::Chat::Chat(data)) => {
                            match obj.model().unwrap().try_chat(data.id) {
                                Some(chat) => obj.set_selected_chat(&chat, show),
                                None => log::warn!("The private chat {} is not known", data.id),
                            }
                        }
                        Err(e) => log::warn!("Failed to create private chat: {:?}", e),
                    }
                }
            )),
        }
    }

    fn set_selected_chat(&self, chat: &model::Chat, show: bool) {
        let imp = self.imp();
        imp.sidebar.set_selected_chat(Some(chat));
        if show {
            imp.split_view.set_show_content(true);
        }
    }

    /// Shows the dialog that creates a group or a channel, and opens the
    /// chat it creates.
    pub(crate) fn show_new_chat_dialog(&self, kind: ui::NewChatKind) {
        let Some(model) = self.model() else {
            return;
        };
        let dialog = ui::NewChatDialog::new(&model, kind);
        dialog.connect_chat_created(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, chat_id| {
                // TDLib sent the `updateNewChat` of the chat before the result.
                match obj.model().and_then(|model| model.try_chat(chat_id)) {
                    Some(chat) => obj.imp().sidebar.set_selected_chat(Some(&chat)),
                    None => log::warn!("The new chat {chat_id} is not known"),
                }
            }
        ));
        dialog.present(Some(self));
    }

    pub(crate) fn handle_paste_action(&self) {
        self.imp().content.handle_paste_action();
    }

    /// Shows the given media in the media viewer of the session.
    ///
    /// The viewer is revealed with a transition that starts at
    /// `source_widget`.
    pub(crate) fn show_media_viewer(
        &self,
        source_widget: &impl IsA<gtk::Widget>,
        chat: &model::Chat,
        entries: Vec<ViewerEntry>,
        index: usize,
    ) {
        self.imp()
            .media_viewer
            .open(source_widget, chat, entries, index);
    }

    pub(crate) fn set_chat_open(&self, open: bool) {
        self.imp().content.set_chat_open(open);
    }

    pub(crate) fn begin_chats_search(&self) {
        let imp = self.imp();
        imp.split_view.set_show_content(false);
        imp.sidebar.begin_chats_search();
    }

    /// Goes back one step, as the back button of Android asks: closes the
    /// media viewer, leaves the chat for the chat list when they do not fit
    /// side by side, or pops a page of the sidebar. Whether it went back.
    pub(crate) fn navigate_back(&self) -> bool {
        let imp = self.imp();
        if imp.media_viewer.is_visible() {
            imp.media_viewer.close();
            return true;
        }
        if imp.split_view.is_collapsed() && imp.split_view.shows_content() {
            imp.split_view.set_show_content(false);
            return true;
        }
        imp.sidebar.navigate_back()
    }

    /// Handles a hotkey of the session or of the chat list.
    fn handle_hotkey(&self, action: &str, arg: Option<i32>) -> bool {
        let imp = self.imp();
        // The media viewer has keys of its own (Ctrl+0).
        if imp.media_viewer.is_visible() {
            return false;
        }
        if action.starts_with("sidebar.") {
            hotkeys::activate(&*imp.sidebar, action, arg)
        } else if action == "chat-history.search" {
            // Also with the focus in the chat list, but not when the chat is
            // hidden behind it (on a phone).
            (!imp.split_view.is_collapsed() || imp.split_view.shows_content())
                && imp.content.begin_chat_search()
        } else {
            hotkeys::activate(self, action, arg)
        }
    }
}

/// Takes the focus from a chat that is hidden behind the chat list, on a
/// phone: its composer kept it, and the on-screen keyboard came up over the
/// chat list when the application was shown again.
fn drop_hidden_focus(split_view: &adw::NavigationSplitView) {
    if !split_view.is_collapsed() || split_view.shows_content() {
        return;
    }
    let (Some(root), Some(content)) = (split_view.root(), split_view.content()) else {
        return;
    };
    if root
        .focus()
        .is_some_and(|focus| focus.is_ancestor(&content))
    {
        root.set_focus(gtk::Widget::NONE);
    }
}

/// The checks of the session widgets that need GTK, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_checks() {
    player_stream::tests::check();
    playback_manager::tests::check();
    audio_player_bar::gtk_check();
    new_chat_dialog::gtk_check();
    sidebar::gtk_checks();
    sidebar_resize::gtk_check();
    content::gtk_checks();
}
