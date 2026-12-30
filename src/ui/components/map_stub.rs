//! The map of a build without libshumate (no `maps` feature, as on Android
//! for now): a placeholder with the coordinates of the marker, with the
//! properties and methods of the real map, so that the templates that use it
//! stay the same.

use std::cell::Cell;
use std::sync::OnceLock;

use adw::prelude::*;
use gtk::glib;
use gtk::subclass::prelude::*;

use crate::utils;

// The golden ratio, as in the real map
#[allow(clippy::approx_constant)]
const PHI: f64 = 1.6180339887;
const MIN_HEIGHT: i32 = 150;
const MAX_HEIGHT: i32 = 225;

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, glib::Enum)]
#[enum_type(name = "LicensePosition")]
pub(crate) enum LicensePosition {
    #[default]
    TopLeft,
    TopRight,
    BottomRight,
    BottomLeft,
}

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub(crate) struct Map {
        pub(super) interactive: Cell<bool>,
        pub(super) license_position: Cell<LicensePosition>,
        pub(super) location: Cell<(f64, f64)>,
        pub(super) label: gtk::Label,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Map {
        const NAME: &'static str = "PaplMap";
        type Type = super::Map;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("map");
            klass.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for Map {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                vec![
                    glib::ParamSpecBoolean::builder("interactive")
                        .explicit_notify()
                        .build(),
                    glib::ParamSpecEnum::builder::<LicensePosition>("license-position")
                        .explicit_notify()
                        .build(),
                ]
            })
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
                "interactive" => self.obj().set_interactive(value.get().unwrap()),
                "license-position" => self.obj().set_license_position(value.get().unwrap()),
                _ => unimplemented!(),
            }
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "interactive" => self.obj().interactive().to_value(),
                "license-position" => self.obj().license_position().to_value(),
                _ => unimplemented!(),
            }
        }

        fn constructed(&self) {
            self.parent_constructed();

            let content = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(6)
                .valign(gtk::Align::Center)
                .build();
            content.append(
                &gtk::Image::builder()
                    .icon_name("mark-location-symbolic")
                    .pixel_size(32)
                    .build(),
            );
            self.label.add_css_class("dim-label");
            self.label.add_css_class("numeric");
            content.append(&self.label);
            content.set_parent(&*self.obj());

            self.obj()
                .set_size_request((MIN_HEIGHT as f64 * PHI) as i32, MIN_HEIGHT);
            self.obj().update_label();
        }

        fn dispose(&self) {
            utils::unparent_children(&*self.obj());
        }
    }

    impl WidgetImpl for Map {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let (min, nat) = match orientation {
                gtk::Orientation::Horizontal => (
                    (MIN_HEIGHT as f64 * PHI) as i32,
                    (MAX_HEIGHT as f64 * PHI) as i32,
                ),
                _ => (MIN_HEIGHT, MAX_HEIGHT),
            };
            let _ = for_size;
            (min, nat, -1, -1)
        }
    }
}

glib::wrapper! {
    pub(crate) struct Map(ObjectSubclass<imp::Map>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Map {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Map {
    pub(crate) fn interactive(&self) -> bool {
        self.imp().interactive.get()
    }

    pub(crate) fn set_interactive(&self, interactive: bool) {
        if self.interactive() == interactive {
            return;
        }
        self.imp().interactive.set(interactive);
        self.notify("interactive");
    }

    pub(crate) fn license_position(&self) -> LicensePosition {
        self.imp().license_position.get()
    }

    pub(crate) fn set_license_position(&self, license_position: LicensePosition) {
        if self.license_position() == license_position {
            return;
        }
        self.imp().license_position.set(license_position);
        self.notify("license-position");
    }

    pub(crate) fn marker_location(&self) -> (f64, f64) {
        self.imp().location.get()
    }

    pub(crate) fn set_custom_marker(&self, _marker: Option<gtk::Widget>) {}

    pub(crate) fn set_marker_position(&self, lat: f64, lon: f64) {
        self.imp().location.set((lat, lon));
        self.update_label();
    }

    pub(crate) fn center_marker(&self, _zoom_level: f64) {}

    fn update_label(&self) {
        let (lat, lon) = self.marker_location();
        self.imp().label.set_label(&format!("{lat:.5}, {lon:.5}"));
    }
}
