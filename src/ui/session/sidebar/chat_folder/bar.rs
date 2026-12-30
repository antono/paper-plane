use std::cell::Cell;
use std::cell::OnceCell;

use glib::Properties;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::CompositeTemplate;

use crate::model;
use crate::ui;
use crate::utils;

mod imp {
    use super::*;

    #[derive(Debug, Properties, CompositeTemplate)]
    #[properties(wrapper_type = super::Bar)]
    #[template(resource = "/app/drey/paper-plane/ui/session/sidebar/chat_folder/bar.ui")]
    pub(crate) struct Bar {
        pub(super) popover_menu: OnceCell<gtk::PopoverMenu>,
        #[property(get, set)]
        pub(super) chat_folder_list: glib::WeakRef<model::ChatFolderList>,
        #[property(get, set)]
        pub(super) selected_chat_list: glib::WeakRef<model::ChatList>,
        /// A row of folders above the chats, or a column beside them.
        #[property(get, set = Self::set_orientation, explicit_notify, builder(gtk::Orientation::Horizontal))]
        pub(super) orientation: Cell<gtk::Orientation>,
        #[template_child]
        pub(super) scrolled_window: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub(super) list_view: TemplateChild<gtk::ListView>,
        #[template_child]
        pub(super) selection: TemplateChild<ui::SidebarChatFolderSelection>,
    }

    impl Default for Bar {
        fn default() -> Self {
            Self {
                popover_menu: Default::default(),
                chat_folder_list: Default::default(),
                selected_chat_list: Default::default(),
                orientation: Cell::new(gtk::Orientation::Horizontal),
                scrolled_window: Default::default(),
                list_view: Default::default(),
                selection: Default::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Bar {
        const NAME: &'static str = "PaplSidebarChatFolderBar";
        type Type = super::Bar;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_callbacks();
            klass.set_css_name("chatfolderbar");
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for Bar {
        fn properties() -> &'static [glib::ParamSpec] {
            Self::derived_properties()
        }

        fn set_property(&self, id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            self.derived_set_property(id, value, pspec)
        }

        fn property(&self, id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            self.derived_property(id, pspec)
        }

        fn dispose(&self) {
            if let Some(popover_menu) = self.popover_menu.get() {
                popover_menu.unparent();
            }
            utils::unparent_children(&*self.obj());
        }
    }

    impl WidgetImpl for Bar {}

    #[gtk::template_callbacks]
    impl Bar {
        fn set_orientation(&self, orientation: gtk::Orientation) {
            if self.orientation.get() == orientation {
                return;
            }
            self.orientation.set(orientation);

            let vertical = orientation == gtk::Orientation::Vertical;
            let obj = &*self.obj();

            self.list_view.set_orientation(orientation);

            let (hpolicy, vpolicy) = if vertical {
                (gtk::PolicyType::Never, gtk::PolicyType::External)
            } else {
                (gtk::PolicyType::External, gtk::PolicyType::Never)
            };
            self.scrolled_window.set_policy(hpolicy, vpolicy);
            self.scrolled_window.set_propagate_natural_height(!vertical);
            self.scrolled_window.set_propagate_natural_width(vertical);

            if vertical {
                obj.add_css_class("vertical");
            } else {
                obj.remove_css_class("vertical");
            }

            obj.notify_orientation();
        }

        #[template_callback]
        fn on_notify_chat_folder_list(&self) {
            if self.obj().chat_folder_list().is_some() {
                self.on_list_view_activated(0);
            }
        }

        #[template_callback]
        fn on_notify_selected_chat_list(&self) {
            if self.obj().selected_chat_list().is_none() {
                self.on_notify_chat_folder_list();
            }
        }

        #[template_callback]
        fn on_scroll_vertical(
            &self,
            _dx: f64,
            dy: f64,
            _scroll: gtk::EventControllerScroll,
        ) -> glib::Propagation {
            // A column of folders scrolls with the wheel by itself.
            if self.orientation.get() == gtk::Orientation::Vertical {
                return glib::Propagation::Proceed;
            }

            let adj = self.scrolled_window.hadjustment();
            adj.set_value(adj.value() + dy * 25.0);

            glib::Propagation::Proceed
        }

        #[template_callback]
        fn on_gesture_click_button_3_pressed(gesture_click: &gtk::GestureClick) {
            gesture_click.set_state(gtk::EventSequenceState::Claimed);
        }

        #[template_callback]
        fn on_list_view_activated(&self, position: u32) {
            self.selection.select_item(position, true);
        }

        #[template_callback]
        fn on_signal_list_item_factory_bind(&self, list_item: &glib::Object) {
            let list_item = list_item.downcast_ref::<gtk::ListItem>().unwrap();
            list_item.set_selectable(false);

            let chat_list = list_item.item().and_downcast::<model::ChatList>().unwrap();

            list_item.set_child(Some(&ui::SidebarChatFolderRow::new(
                &self.obj(),
                &chat_list,
            )));
        }

        #[template_callback]
        fn on_signal_list_item_factory_unbind(&self, list_item: &glib::Object) {
            list_item
                .downcast_ref::<gtk::ListItem>()
                .unwrap()
                .set_child(gtk::Widget::NONE);
        }
    }
}

glib::wrapper! {
    pub(crate) struct Bar(ObjectSubclass<imp::Bar>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Bar {
    /// Shows the folder `delta` folders after the selected one, if there is
    /// one, and gives the focus to the folder shown.
    pub(crate) fn focus_relative(&self, delta: i32) -> bool {
        self.select_relative(delta);
        self.focus_selected()
    }

    /// Gives the focus to the selected folder, scrolling to it.
    pub(crate) fn focus_selected(&self) -> bool {
        if !self.is_visible() {
            return false;
        }
        let Some(position) = self.selected_position() else {
            return false;
        };
        let list_view = &*self.imp().list_view;
        list_view.scroll_to(position, gtk::ListScrollFlags::FOCUS, None);
        list_view.grab_focus()
    }

    fn selected_position(&self) -> Option<u32> {
        let selection = &*self.imp().selection;
        self.selected_chat_list()
            .map(|list| selection.find_item_position(&list, 0, selection.n_items()))
            .filter(|&pos| pos != gtk::INVALID_LIST_POSITION)
    }

    /// Shows the folder `delta` folders after the selected one (before it
    /// if negative).
    pub(crate) fn select_relative(&self, delta: i32) -> bool {
        let selection = &*self.imp().selection;
        let n_items = selection.n_items();
        let current = self.selected_position().unwrap_or(0);
        let target = current as i64 + delta as i64;
        if !self.is_visible() || target < 0 || target >= n_items as i64 {
            return false;
        }
        selection.select_item(target as u32, true)
    }

    pub(crate) fn popover_menu(&self) -> gtk::PopoverMenu {
        self.imp()
            .popover_menu
            .get_or_init(|| {
                gtk::Builder::from_resource(
                    "/app/drey/paper-plane/ui/session/sidebar/chat_folder/row_menu.ui",
                )
                .object::<gtk::PopoverMenu>("popover_menu")
                .unwrap()
            })
            .to_owned()
    }
}
