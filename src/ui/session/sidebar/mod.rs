mod avatar;
mod chat_folder;
mod chat_list;
mod mini_thumbnail;
mod row;
mod search;
mod selection;

use std::cell::Cell;
use std::cell::OnceCell;

use glib::clone;
use glib::closure;
use glib::Properties;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::CompositeTemplate;

pub(crate) use self::avatar::Avatar;
pub(crate) use self::chat_folder::Bar as ChatFolderBar;
pub(crate) use self::chat_folder::Icon as ChatFolderIcon;
pub(crate) use self::chat_folder::Row as ChatFolderRow;
pub(crate) use self::chat_folder::Selection as ChatFolderSelection;
pub(crate) use self::chat_list::ChatList;
pub(crate) use self::mini_thumbnail::MiniThumbnail;
pub(crate) use self::row::Row;
pub(crate) use self::search::ItemRow as SearchItemRow;
pub(crate) use self::search::Row as SearchRow;
pub(crate) use self::search::Search;
pub(crate) use self::search::Section as SearchSection;
pub(crate) use self::search::SectionRow as SearchSectionRow;
pub(crate) use self::search::SectionType as SearchSectionType;
pub(crate) use self::selection::Selection;
use crate::model;
use crate::ui;
use crate::utils;

mod imp {
    use super::*;

    #[derive(Debug, Default, Properties, CompositeTemplate)]
    #[properties(wrapper_type = super::Sidebar)]
    #[template(resource = "/app/drey/paper-plane/ui/session/sidebar/mod.ui")]
    pub(crate) struct Sidebar {
        #[property(get, set)]
        pub(super) compact: Cell<bool>,
        #[property(get, set, nullable)]
        pub(super) selected_chat: glib::WeakRef<model::Chat>,
        #[property(get, set = Self::set_session, explicit_notify)]
        pub(super) session: glib::WeakRef<model::ClientStateSession>,
        pub(super) row_menu: OnceCell<gtk::PopoverMenu>,
        #[template_child]
        pub(super) navigation_view: TemplateChild<adw::NavigationView>,
        #[template_child]
        pub(super) main_view: TemplateChild<adw::ToolbarView>,
        #[template_child]
        pub(super) search: TemplateChild<Search>,
        #[template_child]
        pub(super) title_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) archive_unread_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) snow: TemplateChild<ui::Snow>,
        #[template_child]
        pub(super) folder_bar: TemplateChild<ui::SidebarChatFolderBar>,
        #[template_child]
        pub(super) chat_list: TemplateChild<ChatList>,
        #[template_child]
        pub(super) archive_chat_list: TemplateChild<ChatList>,
        #[template_child]
        pub(super) main_header: TemplateChild<adw::HeaderBar>,
        #[template_child]
        pub(super) main_avatar_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) folder_column: TemplateChild<adw::ToolbarView>,
        #[template_child]
        pub(super) folder_column_box: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) folder_separator: TemplateChild<gtk::Separator>,
        /// The settings, kept to follow `chat-folders-position`. They are
        /// missing where the schema is not installed, as in the tests.
        pub(super) settings: OnceCell<Option<gio::Settings>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sidebar {
        const NAME: &'static str = "PaplSidebar";
        type Type = super::Sidebar;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_callbacks();

            klass.install_action("sidebar.show-sessions", None, move |widget, _, _| {
                widget.show_sessions();
            });

            klass.install_action("sidebar.start-search", None, move |widget, _, _| {
                widget.begin_chats_search();
            });

            klass.install_action("sidebar.show-archived-chats", None, move |widget, _, _| {
                widget.show_archived_chats();
            });

            klass.install_action("sidebar.next-chat", None, |widget, _, _| {
                widget.visible_chat_list().open_relative(1, false);
            });
            klass.install_action("sidebar.prev-chat", None, |widget, _, _| {
                widget.visible_chat_list().open_relative(-1, false);
            });
            klass.install_action("sidebar.next-unread-chat", None, |widget, _, _| {
                widget.visible_chat_list().open_relative(1, true);
            });
            klass.install_action("sidebar.prev-unread-chat", None, |widget, _, _| {
                widget.visible_chat_list().open_relative(-1, true);
            });
            klass.install_action(
                "sidebar.select-chat",
                Some(glib::VariantTy::INT32),
                |widget, _, variant| {
                    let n: i32 = variant.and_then(|v| v.get()).unwrap();
                    if n > 0 {
                        widget.visible_chat_list().open_position(n as u32 - 1);
                    }
                },
            );
            klass.install_action("sidebar.next-folder", None, |widget, _, _| {
                widget.imp().folder_bar.select_relative(1);
            });
            klass.install_action("sidebar.prev-folder", None, |widget, _, _| {
                widget.imp().folder_bar.select_relative(-1);
            });
            klass.install_action("sidebar.toggle-pin", None, |widget, _, _| {
                if let Some(item) = widget.selected_item() {
                    row::toggle_pinned(&item);
                }
            });
            klass.install_action("sidebar.toggle-archive", None, |widget, _, _| {
                if let Some(item) = widget.selected_item() {
                    row::toggle_archived(widget, &item);
                }
            });
            klass.install_action("sidebar.toggle-read", None, |widget, _, _| {
                if let Some(chat) = widget.selected_chat() {
                    row::toggle_read(&chat);
                }
            });
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[gtk::template_callbacks]
    impl Sidebar {
        fn set_session(&self, session: Option<&model::ClientStateSession>) {
            let obj = &*self.obj();
            if obj.session().as_ref() == session {
                return;
            }

            if let Some(session) = session {
                session.archive_chat_list().connect_items_changed(clone!(
                    #[weak]
                    obj,
                    move |chat_list, _, _, _| {
                        if chat_list.n_items() == 0 {
                            obj.imp().navigation_view.pop_to_tag("chats");
                        }
                    }
                ));
            }

            self.session.set(session);
            obj.notify_session();
        }

        /// Shows the chat folders in a row above the chats or in a column
        /// on their left, as the `chat-folders-position` setting says.
        fn update_folder_bar_position(&self) {
            let left = self
                .settings
                .get()
                .and_then(Option::as_ref)
                .is_some_and(|settings| settings.string("chat-folders-position") == "left");
            self.place_folder_bar(left);
        }

        /// Puts the folder bar in a column on the left of the chats, or in
        /// a row above them.
        pub(super) fn place_folder_bar(&self, left: bool) {
            let bar = self.folder_bar.get();
            let column_box = self.folder_column_box.upcast_ref::<gtk::Widget>();
            let in_column = bar.parent().as_ref() == Some(column_box);

            if left && !in_column {
                self.main_view.remove(&bar);
                self.folder_column_box.append(&bar);
            } else if !left && in_column {
                self.folder_column_box.remove(&bar);
                // The folder bar is the last of the top bars.
                self.main_view.add_top_bar(&bar);
            }

            bar.set_orientation(if left {
                gtk::Orientation::Vertical
            } else {
                gtk::Orientation::Horizontal
            });

            self.update_folder_column();
        }

        /// Shows the column of folders, with a line between it and the
        /// chats, when the folders are on the left. The column runs the
        /// full height of the page: the avatar and the window buttons of
        /// the start move to its header.
        fn update_folder_column(&self) {
            let bar = &*self.folder_bar;
            // Its own flag: inside the hidden column the bar is not "visible"
            // in the sense of `is_visible()`, which looks at the parents.
            let shown = bar.get_visible() && bar.orientation() == gtk::Orientation::Vertical;

            self.folder_column.set_visible(shown);
            self.folder_separator.set_visible(shown);
            self.main_avatar_button.set_visible(!shown);
            self.main_header.set_show_start_title_buttons(!shown);
        }

        #[template_callback]
        fn close_search(&self) {
            self.navigation_view.pop_to_tag("chats");
        }
    }

    impl ObjectImpl for Sidebar {
        fn properties() -> &'static [glib::ParamSpec] {
            Self::derived_properties()
        }

        fn set_property(&self, id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            self.derived_set_property(id, value, pspec)
        }

        fn property(&self, id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            self.derived_property(id, pspec)
        }

        fn constructed(&self) {
            self.parent_constructed();

            let obj = &*self.obj();

            let session_expr = Self::Type::this_expression("session");

            session_expr
                .chain_property::<model::ClientStateSession>("chat-folder-list")
                .chain_property::<model::ChatFolderList>("has-folders")
                .bind(&self.folder_bar.get(), "visible", Some(obj));

            self.folder_bar.connect_visible_notify(clone!(
                #[weak]
                obj,
                move |_| obj.imp().update_folder_column()
            ));

            let settings = self.settings.get_or_init(|| {
                gio::SettingsSchemaSource::default()
                    .and_then(|source| source.lookup(crate::config::APP_ID, true))
                    .map(|_| gio::Settings::new(crate::config::APP_ID))
            });
            if let Some(settings) = settings {
                settings.connect_changed(
                    Some("chat-folders-position"),
                    clone!(
                        #[weak]
                        obj,
                        move |_, _| obj.imp().update_folder_bar_position()
                    ),
                );
            }
            self.update_folder_bar_position();

            let archive_chat_list_expr =
                session_expr.chain_property::<model::ClientStateSession>("archive-chat-list");

            let archive_chat_list_unread_count_expr =
                archive_chat_list_expr.chain_property::<model::ChatList>("unread-chat-count");

            archive_chat_list_expr
                .chain_property::<model::ChatList>("len")
                .chain_closure::<String>(closure!(|_: Self::Type, len: u32| {
                    if len > 0 {
                        "archive-button"
                    } else {
                        "chats-label"
                    }
                }))
                .bind(&self.title_stack.get(), "visible-child-name", Some(obj));

            archive_chat_list_unread_count_expr.bind(
                &self.archive_unread_label.get(),
                "label",
                Some(obj),
            );
            archive_chat_list_unread_count_expr.bind(
                &self.archive_unread_label.get(),
                "visible",
                Some(obj),
            );
        }

        fn dispose(&self) {
            utils::unparent_children(&*self.obj());
        }
    }

    impl WidgetImpl for Sidebar {
        fn direction_changed(&self, previous_direction: gtk::TextDirection) {
            let obj = self.obj();

            if obj.direction() == previous_direction {
                return;
            }

            if let Some(menu) = self.row_menu.get() {
                menu.set_halign(if obj.direction() == gtk::TextDirection::Rtl {
                    gtk::Align::End
                } else {
                    gtk::Align::Start
                });
            }
        }
    }
}

glib::wrapper! {
    pub(crate) struct Sidebar(ObjectSubclass<imp::Sidebar>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Sidebar {
    pub(crate) fn row_menu(&self) -> &gtk::PopoverMenu {
        self.imp().row_menu.get_or_init(|| {
            let menu =
                gtk::Builder::from_resource("/app/drey/paper-plane/ui/session/sidebar/row_menu.ui")
                    .object::<gtk::PopoverMenu>("menu")
                    .unwrap();

            menu.set_halign(if self.direction() == gtk::TextDirection::Rtl {
                gtk::Align::End
            } else {
                gtk::Align::Start
            });

            menu
        })
    }

    pub(crate) fn show_sessions(&self) {
        self.imp().navigation_view.push_by_tag("sessions");
    }

    /// Pops the page of the sidebar on top (the search, the archive, …), if
    /// there is one over the chats. Whether it popped one.
    pub(crate) fn navigate_back(&self) -> bool {
        let navigation_view = &self.imp().navigation_view;
        navigation_view.navigation_stack().n_items() > 1 && navigation_view.pop()
    }

    pub(crate) fn begin_chats_search(&self) {
        let imp = self.imp();
        imp.search.reset();
        imp.search.grab_focus();
        imp.navigation_view.push_by_tag("search");
    }

    /// The tag of the page the sidebar shows: `chats`, `search`, ….
    pub(crate) fn visible_page_tag(&self) -> Option<glib::GString> {
        self.imp()
            .navigation_view
            .visible_page()
            .and_then(|page| adw::prelude::NavigationPageExt::tag(&page))
    }

    pub(crate) fn show_archived_chats(&self) {
        self.imp().navigation_view.push_by_tag("archived-chats");
    }

    /// The chat list on screen: the archive while it is shown, else the
    /// chats of the selected folder.
    fn visible_chat_list(&self) -> ChatList {
        let imp = self.imp();
        if self.visible_page_tag().as_deref() == Some("archived-chats") {
            imp.archive_chat_list.get()
        } else {
            imp.chat_list.get()
        }
    }

    /// The item of the selected chat: in the list on screen, else in the main
    /// list or the archive.
    fn selected_item(&self) -> Option<model::ChatListItem> {
        let imp = self.imp();
        self.visible_chat_list()
            .selected_item()
            .or_else(|| imp.chat_list.selected_item())
            .or_else(|| imp.archive_chat_list.selected_item())
    }
}

/// The checks of the sidebar that need GTK, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_checks() {
    row::gtk_check();
    selection::gtk_check();
    gtk_check_folder_bar_position();
    chat_list::gtk_check();
    chat_list::gtk_check_row_pool();
}

/// The folder bar moves between the top bars and a column on the left
/// that runs the full height of the page, with the avatar above it.
#[cfg(test)]
fn gtk_check_folder_bar_position() {
    eprintln!("chat folders on the left and at the top");

    let sidebar: Sidebar = glib::Object::new();
    let imp = sidebar.imp();
    let bar = imp.folder_bar.get();
    bar.set_visible(true);
    let column = imp.folder_column.get();

    let shows_column = |shown: bool| {
        assert_eq!(column.get_visible(), shown);
        assert_eq!(imp.folder_separator.get_visible(), shown);
        assert_eq!(imp.main_avatar_button.get_visible(), !shown);
        assert_eq!(imp.main_header.shows_start_title_buttons(), !shown);
    };

    for _ in 0..2 {
        imp.place_folder_bar(true);
        assert_eq!(bar.parent(), Some(imp.folder_column_box.get().upcast()));
        // The column is beside the whole toolbar view, header included.
        assert_eq!(
            column.parent(),
            imp.main_view.parent(),
            "the column is not beside the header of the chats"
        );
        assert_eq!(bar.orientation(), gtk::Orientation::Vertical);
        assert!(bar.has_css_class("vertical"));
        shows_column(true);

        bar.set_visible(false);
        shows_column(false);
        bar.set_visible(true);
        shows_column(true);

        imp.place_folder_bar(false);
        assert_eq!(imp.folder_column_box.first_child(), None);
        assert!(bar.parent().is_some());
        assert_eq!(bar.orientation(), gtk::Orientation::Horizontal);
        assert!(!bar.has_css_class("vertical"));
        shows_column(false);
    }
}
