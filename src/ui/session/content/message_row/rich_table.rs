use std::collections::HashSet;

use adw::prelude::*;
use gtk::glib;
use gtk::subclass::prelude::*;

use crate::rich_message;
use crate::ui;

/// The width the table asks for at least: a wider one scrolls.
const MIN_WIDTH: i32 = 60;
/// A column narrower than this many characters is not made any narrower: the
/// table scrolls instead of breaking every word.
const MIN_COLUMN_CHARS: i32 = 14;
/// The most rows or columns a cell spans, whatever the message says.
const MAX_SPAN: i32 = 100;

mod imp {
    use super::*;

    /// The grid of the cells inside of the scrolled window. A scrolled window
    /// asks for the height of its content at no width in particular, which a
    /// grid answers with that of its narrowest layout, the tallest one.
    #[derive(Debug, Default)]
    pub(crate) struct RichTableContent {
        pub(super) grid: gtk::Grid,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RichTableContent {
        const NAME: &'static str = "PaplRichTableContent";
        type Type = super::RichTableContent;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for RichTableContent {
        fn constructed(&self) {
            self.parent_constructed();
            self.grid.set_parent(&*self.obj());
        }

        fn dispose(&self) {
            self.grid.unparent();
        }
    }

    impl WidgetImpl for RichTableContent {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let (minimum, natural, _, _) = self.grid.measure(gtk::Orientation::Horizontal, -1);
            let height = |width| self.grid.measure(gtk::Orientation::Vertical, width).0;

            if orientation == gtk::Orientation::Vertical {
                let width = if for_size < 0 { natural } else { for_size };
                let height = height(width.max(minimum));
                (height, height, -1, -1)
            } else if for_size < 0 {
                (minimum, natural, -1, -1)
            } else {
                // The narrowest layout that is not taller than `for_size`.
                let (mut low, mut high) = (minimum, natural);
                while low < high {
                    let middle = low + (high - low) / 2;
                    if height(middle) <= for_size {
                        high = middle;
                    } else {
                        low = middle + 1;
                    }
                }
                (low, natural, -1, -1)
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.grid.allocate(width, height, baseline, None);
        }
    }

    /// A table of a rich message. Its cells wrap to fit the bubble, and once
    /// they can not get any narrower, it scrolls horizontally.
    #[derive(Debug, Default)]
    pub(crate) struct RichTable {
        pub(super) scrolled_window: gtk::ScrolledWindow,
        pub(super) content: super::RichTableContent,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RichTable {
        const NAME: &'static str = "PaplRichTable";
        type Type = super::RichTable;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("richtable");
        }
    }

    impl ObjectImpl for RichTable {
        fn constructed(&self) {
            self.parent_constructed();

            let scrolled_window = &self.scrolled_window;
            scrolled_window.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
            scrolled_window.set_child(Some(&self.content));
            scrolled_window.set_parent(&*self.obj());

            self.obj().set_halign(gtk::Align::Start);
            self.obj().set_overflow(gtk::Overflow::Hidden);
        }

        fn dispose(&self) {
            self.scrolled_window.unparent();
        }
    }

    impl WidgetImpl for RichTable {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            // The scrolled window does not know the height of its content at
            // a given width. Below its minimum width the content scrolls.
            let (narrowest, _, _, _) = self.content.measure(gtk::Orientation::Horizontal, -1);
            if orientation == gtk::Orientation::Horizontal {
                let (minimum, natural, _, _) = self.content.measure(orientation, for_size);
                let minimum = if minimum == narrowest {
                    minimum.min(MIN_WIDTH)
                } else {
                    minimum
                };
                (minimum, natural, -1, -1)
            } else {
                let width = if for_size < 0 {
                    for_size
                } else {
                    for_size.max(narrowest)
                };
                self.content.measure(orientation, width)
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            // GTK expects every allocation to follow a measurement
            self.scrolled_window
                .measure(gtk::Orientation::Horizontal, -1);
            self.scrolled_window.allocate(width, height, baseline, None);
        }
    }
}

glib::wrapper! {
    pub(crate) struct RichTableContent(ObjectSubclass<imp::RichTableContent>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for RichTableContent {
    fn default() -> Self {
        glib::Object::new()
    }
}

glib::wrapper! {
    pub(crate) struct RichTable(ObjectSubclass<imp::RichTable>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl RichTable {
    pub(crate) fn new(table: &rich_message::Table) -> Self {
        let obj: Self = glib::Object::new();
        let grid = &obj.imp().content.imp().grid;

        for (class, wanted) in [
            ("bordered", table.is_bordered),
            ("striped", table.is_striped),
            ("compact", table.is_compact),
        ] {
            if wanted {
                obj.add_css_class(class);
            }
        }

        let rows = table.rows.len() as i32;
        for (cell, column, row) in cell_positions(&table.rows) {
            let rowspan = cell.rowspan.min(MAX_SPAN).min(rows - row);
            let child = cell_widget(cell);
            if row % 2 == 1 {
                child.add_css_class("odd");
            }
            if row + rowspan == rows {
                child.add_css_class("last-row");
            }
            if column == 0 {
                child.add_css_class("first-column");
            }
            grid.attach(&child, column, row, cell.colspan.min(MAX_SPAN), rowspan);
        }

        obj
    }
}

/// The cells with their column and row: a cell comes after those of its row
/// and those that span down to it.
fn cell_positions(
    rows: &[Vec<rich_message::TableCell>],
) -> Vec<(&rich_message::TableCell, i32, i32)> {
    let mut taken = HashSet::new();
    let mut positions = vec![];

    for (row, cells) in (0..).zip(rows) {
        let mut column = 0;
        for cell in cells {
            while taken.contains(&(column, row)) {
                column += 1;
            }
            positions.push((cell, column, row));

            let colspan = cell.colspan.min(MAX_SPAN);
            for below in 1..cell.rowspan.min(MAX_SPAN) {
                taken.extend((column..column + colspan).map(|column| (column, row + below)));
            }
            column += colspan;
        }
    }

    positions
}

fn cell_widget(cell: &rich_message::TableCell) -> gtk::Widget {
    let bin = adw::Bin::new();
    bin.add_css_class("cell");
    if cell.is_header {
        bin.add_css_class("header");
    }

    if let Some(markup) = &cell.markup {
        let label: ui::MessageLabel = glib::Object::new();
        label.set_label(markup.clone());
        label.set_cell_layout(cell.align, MIN_COLUMN_CHARS);
        label.set_valign(cell.valign);
        bin.set_child(Some(&label));
    }

    bin.upcast()
}

#[cfg(test)]
fn test_table(rows: &[&[&str]]) -> rich_message::Table {
    rich_message::Table {
        caption: String::new(),
        rows: rows
            .iter()
            .map(|row| row.iter().map(|text| test_cell(text)).collect())
            .collect(),
        is_bordered: true,
        is_striped: false,
        is_compact: false,
    }
}

#[cfg(test)]
fn test_cell(text: &str) -> rich_message::TableCell {
    rich_message::TableCell {
        markup: Some(text.to_owned()),
        is_header: false,
        colspan: 1,
        rowspan: 1,
        align: gtk::Align::Start,
        valign: gtk::Align::Start,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spanning_cells_push_the_others_aside() {
        let mut table = test_table(&[&["tall", "wide"], &["a", "b"], &["c", "d", "e"]]);
        table.rows[0][0].rowspan = 2;
        table.rows[0][1].colspan = 2;

        let positions: Vec<_> = cell_positions(&table.rows)
            .into_iter()
            .map(|(cell, column, row)| (cell.markup.as_deref().unwrap(), column, row))
            .collect();
        assert_eq!(
            positions,
            [
                ("tall", 0, 0),
                ("wide", 1, 0),
                ("a", 1, 1),
                ("b", 2, 1),
                ("c", 0, 2),
                ("d", 1, 2),
                ("e", 2, 2),
            ]
        );
    }
}

/// The layout of a table, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_check() {
    crate::model::test_support::isolated(|| {
        eprintln!("rich table: cells wrap, then the table scrolls");

        let height = |table: &RichTable, width| table.measure(gtk::Orientation::Vertical, width).1;

        let long = "a cell with a text that is long enough to be wrapped when it has to";
        let table = RichTable::new(&test_table(&[&["137", long], &["b", long]]));
        let (minimum, natural, _, _) = table.measure(gtk::Orientation::Horizontal, -1);
        assert!(minimum <= MIN_WIDTH, "{minimum}");
        assert!(natural > 300, "{natural}");
        // The cells wrap when the table gets narrower ...
        assert!(height(&table, 300) > height(&table, natural));
        // ... down to a readable width, below which it scrolls.
        let (readable, _, _, _) = table
            .imp()
            .content
            .measure(gtk::Orientation::Horizontal, -1);
        assert!(readable > MIN_WIDTH && readable < 300, "{readable}");
        assert_eq!(height(&table, MIN_WIDTH), height(&table, readable));

        let window = gtk::Window::new();
        window.set_default_size(readable / 2, 600);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::External, gtk::PolicyType::Never);
        table.set_halign(gtk::Align::Fill);
        scroll.set_child(Some(&table));
        window.set_child(Some(&scroll));
        window.present();
        let context = glib::MainContext::default();
        for _ in 0..200 {
            if table.imp().content.width() > 0 {
                break;
            }
            context.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let grid_width = table.imp().content.width();
        assert!(
            grid_width >= readable,
            "the cells keep a readable width: {grid_width} of {readable}"
        );
        window.destroy();
    });
}
