//! The map window of a build without libshumate (no `maps` feature): the
//! placeholder map of [`super::map_stub`], in a window of its own.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::glib;

use crate::ui;

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub(crate) struct MapWindow {
        pub(super) map: ui::Map,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MapWindow {
        const NAME: &'static str = "PaplMapWindow";
        type Type = super::MapWindow;
        type ParentType = adw::Window;
    }

    impl ObjectImpl for MapWindow {
        fn constructed(&self) {
            self.parent_constructed();

            let obj = self.obj();
            obj.set_default_size(800, 600);
            obj.set_modal(true);

            let toolbar_view = adw::ToolbarView::new();
            toolbar_view.add_top_bar(&adw::HeaderBar::new());
            self.map.set_vexpand(true);
            toolbar_view.set_content(Some(&self.map));
            obj.set_content(Some(&toolbar_view));
        }
    }

    impl WidgetImpl for MapWindow {}
    impl WindowImpl for MapWindow {}
    impl AdwWindowImpl for MapWindow {}
}

glib::wrapper! {
    pub(crate) struct MapWindow(ObjectSubclass<imp::MapWindow>)
        @extends gtk::Widget, gtk::Window, adw::Window,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl MapWindow {
    pub(crate) fn new(parent: Option<&gtk::Window>) -> Self {
        glib::Object::builder()
            .property("transient-for", parent)
            .build()
    }

    pub(crate) fn map(&self) -> ui::Map {
        self.imp().map.clone()
    }

    pub(crate) fn center_marker(&self) {}
}
