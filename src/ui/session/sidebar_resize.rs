//! Resizing the chat list by dragging its edge.
//!
//! `AdwNavigationSplitView` has no handle of its own: its sidebar is as wide
//! as `sidebar-width-fraction` of the split view, kept between
//! `min-sidebar-width` and `max-sidebar-width`. A drag of the handle at the
//! edge of the content sets the maximum to the chosen width and the fraction
//! to a half, so the sidebar is as wide as chosen, but never wider than half
//! of the window. The width is kept in the `sidebar-width` setting, shared by
//! all accounts; 0 there keeps the original automatic width.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use gtk::glib;
use gtk::graphene;

/// The setting with the chosen width, 0 for the automatic one.
pub(crate) const SETTING: &str = "sidebar-width";

/// The narrowest sidebar, `min-sidebar-width` of the split view.
pub(crate) const MIN_WIDTH: i32 = 260;
/// The automatic width, `max-sidebar-width` and `sidebar-width-fraction` of
/// the split view in `mod.blp`.
const AUTO_MAX_WIDTH: f64 = 340.0;
const AUTO_FRACTION: f64 = 0.4;
/// With a chosen width, the sidebar takes at most half of the split view.
const CHOSEN_FRACTION: f64 = 0.5;

/// Sizes the sidebar of `split_view` to `width`, or to the automatic width
/// for 0.
pub(crate) fn apply(split_view: &adw::NavigationSplitView, width: i32) {
    if width <= 0 {
        split_view.set_max_sidebar_width(AUTO_MAX_WIDTH);
        split_view.set_sidebar_width_fraction(AUTO_FRACTION);
    } else {
        split_view.set_max_sidebar_width(f64::from(width.max(MIN_WIDTH)));
        split_view.set_sidebar_width_fraction(CHOSEN_FRACTION);
    }
    split_view.set_min_sidebar_width(f64::from(MIN_WIDTH));
}

/// The width that a drag to `width` gives in a split view `total` wide:
/// no narrower than the minimum, no wider than half of the split view.
pub(crate) fn clamp_width(width: f64, total: i32) -> i32 {
    let max = (total / 2).max(MIN_WIDTH);
    // The value is within the range of `i32` after the clamp.
    width.round().clamp(f64::from(MIN_WIDTH), f64::from(max)) as i32
}

/// Resizes the sidebar of a split view by drags and keeps its width in the
/// settings.
#[derive(Debug)]
pub(crate) struct SidebarResizer {
    split_view: adw::NavigationSplitView,
    settings: gio::Settings,
    /// The width of the sidebar when the drag began, and the width it was
    /// dragged to.
    drag: Cell<Option<(i32, i32)>>,
}

impl SidebarResizer {
    /// Sizes the sidebar of `split_view` as the settings say, follows them,
    /// and lets drags of `handle` resize it. The handle is hidden while the
    /// split view is collapsed (on a phone).
    pub(crate) fn attach(
        split_view: &adw::NavigationSplitView,
        handle: &impl IsA<gtk::Widget>,
        settings: &gio::Settings,
    ) -> Rc<Self> {
        let resizer = Rc::new(Self {
            split_view: split_view.clone(),
            settings: settings.clone(),
            drag: Cell::new(None),
        });
        apply(split_view, settings.int(SETTING));

        let weak = Rc::downgrade(&resizer);
        settings.connect_changed(Some(SETTING), move |settings, key| {
            if let Some(resizer) = weak.upgrade() {
                // A drag of this split view is not undone by another one.
                if resizer.drag.get().is_none() {
                    apply(&resizer.split_view, settings.int(key));
                }
            }
        });

        let handle = handle.as_ref();
        split_view
            .bind_property("collapsed", handle, "visible")
            .invert_boolean()
            .sync_create()
            .build();
        handle.set_cursor_from_name(Some("col-resize"));

        let gesture = gtk::GestureDrag::new();
        // The pointer is followed in the coordinates of the split view, as
        // the handle moves with the edge it drags.
        let start_x = Rc::new(Cell::new(0.0));
        gesture.connect_drag_begin(glib::clone!(
            #[weak]
            resizer,
            #[strong]
            start_x,
            move |gesture, x, y| match resizer.pointer_x(gesture, x, y) {
                Some(x) => {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    start_x.set(x);
                    resizer.begin();
                }
                None => {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                }
            }
        ));
        gesture.connect_drag_update(glib::clone!(
            #[weak]
            resizer,
            #[strong]
            start_x,
            move |gesture, _, _| {
                let point = gesture.point(gesture.current_sequence().as_ref());
                if let Some(x) = point.and_then(|(x, y)| resizer.pointer_x(gesture, x, y)) {
                    resizer.update(x - start_x.get());
                }
            }
        ));
        gesture.connect_drag_end(glib::clone!(
            #[weak]
            resizer,
            move |_, _, _| resizer.end()
        ));
        handle.add_controller(gesture);

        resizer
    }

    /// The x of a point of the handle of `gesture` in the split view.
    fn pointer_x(&self, gesture: &gtk::GestureDrag, x: f64, y: f64) -> Option<f64> {
        let handle = gesture.widget()?;
        let point =
            handle.compute_point(&self.split_view, &graphene::Point::new(x as f32, y as f32))?;
        Some(f64::from(point.x()))
    }

    /// Begins a drag of the edge of the sidebar.
    pub(crate) fn begin(&self) {
        let width = self
            .split_view
            .sidebar()
            .map_or(MIN_WIDTH, |sidebar| sidebar.width());
        self.drag.set(Some((width, width)));
    }

    /// Moves the edge of the sidebar `dx` pixels away from where the drag
    /// began.
    pub(crate) fn update(&self, dx: f64) {
        let Some((start, _)) = self.drag.get() else {
            return;
        };
        // The sidebar is on the right in right-to-left languages.
        let dx = if self.split_view.direction() == gtk::TextDirection::Rtl {
            -dx
        } else {
            dx
        };
        let width = clamp_width(f64::from(start) + dx, self.split_view.width());
        self.drag.set(Some((start, width)));
        apply(&self.split_view, width);
    }

    /// Ends the drag and keeps the width the sidebar was dragged to.
    pub(crate) fn end(&self) {
        if let Some((start, width)) = self.drag.take() {
            if width != start {
                if let Err(e) = self.settings.set_int(SETTING, width) {
                    log::warn!("Failed to save the width of the chat list: {e}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_stay_between_the_minimum_and_half_of_the_window() {
        assert_eq!(clamp_width(400.4, 1200), 400);
        assert_eq!(clamp_width(100.0, 1200), MIN_WIDTH);
        assert_eq!(clamp_width(900.0, 1200), 600);
        // A narrow window still allows the minimum.
        assert_eq!(clamp_width(400.0, 400), MIN_WIDTH);
    }
}

/// Builds a split view in a window, drags the edge of its sidebar and
/// restores the width from the settings.
#[cfg(test)]
pub(crate) fn gtk_check() {
    use crate::config;

    eprintln!("resizable chat list");

    let settings = gio::Settings::new(config::APP_ID);
    settings.reset(SETTING);

    let context = glib::MainContext::default();
    let run_until = |done: &dyn Fn() -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !done() && std::time::Instant::now() < deadline {
            context.iteration(false);
        }
        // A few more for the layout after the change.
        for _ in 0..20 {
            context.iteration(false);
        }
    };

    let window = |width: i32| {
        let split_view = adw::NavigationSplitView::new();
        split_view.set_sidebar(Some(&adw::NavigationPage::new(
            &gtk::Box::new(gtk::Orientation::Vertical, 0),
            "Chats",
        )));
        let handle = gtk::Box::new(gtk::Orientation::Vertical, 0);
        split_view.set_content(Some(&adw::NavigationPage::new(&handle, "Content")));
        let window = gtk::Window::new();
        window.set_default_size(width, 600);
        window.set_child(Some(&split_view));
        window.present();
        (window, split_view, handle)
    };
    let sidebar_width =
        |split_view: &adw::NavigationSplitView| split_view.sidebar().unwrap().width();

    let (first, split_view, handle) = window(1200);
    let resizer = SidebarResizer::attach(&split_view, &handle, &settings);
    run_until(&|| split_view.width() == 1200);
    assert_eq!(split_view.width(), 1200, "the window is shown");
    assert_eq!(sidebar_width(&split_view), 340, "the automatic width");
    assert!(handle.get_visible());
    assert_eq!(
        handle.cursor().and_then(|c| c.name()).as_deref(),
        Some("col-resize")
    );

    // Wider, up to half of the window, and narrower, down to the minimum.
    for (dx, expected) in [(160.0, 500), (2000.0, 600), (-2000.0, MIN_WIDTH)] {
        resizer.begin();
        resizer.update(dx);
        run_until(&|| sidebar_width(&split_view) == expected);
        assert_eq!(sidebar_width(&split_view), expected, "a drag by {dx}");
        resizer.end();
        assert_eq!(settings.int(SETTING), expected, "the width is kept");
    }
    resizer.begin();
    resizer.update(160.0);
    resizer.end();
    assert_eq!(settings.int(SETTING), 420);

    // Another window (account, or the next start) takes the kept width.
    let (second, other, other_handle) = window(1000);
    let _other = SidebarResizer::attach(&other, &other_handle, &settings);
    run_until(&|| other.width() == 1000 && sidebar_width(&other) == 420);
    assert_eq!(sidebar_width(&other), 420, "the kept width is restored");

    // A kept width wider than half of a window gives half of it.
    settings.set_int(SETTING, 600).unwrap();
    run_until(&|| sidebar_width(&other) == 500);
    assert_eq!(sidebar_width(&other), 500, "half of a narrower window");
    assert_eq!(sidebar_width(&split_view), 600);

    // On a phone, the split view collapses and there is no handle.
    other.set_collapsed(true);
    assert!(!other_handle.get_visible());
    other.set_collapsed(false);
    assert!(other_handle.get_visible());

    // Back to the automatic width.
    settings.reset(SETTING);
    run_until(&|| sidebar_width(&split_view) == 340);
    assert_eq!(sidebar_width(&split_view), 340);

    first.destroy();
    second.destroy();
}
