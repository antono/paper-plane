//! Mini Apps in a build without WebKit (no `mini-apps` feature, as on
//! Android, which has no WebKitGTK): opening one tells the user that this
//! build cannot show it.

use adw::prelude::*;
use gettextrs::gettext;

use crate::model;

/// How a Mini App was opened.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) enum Launch {
    Chat(model::Chat),
    Keyboard { button_text: String },
}

fn unavailable(parent: &impl IsA<gtk::Widget>) {
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Mini Apps Are Not Available"))
        .body(gettext(
            "This version of Paper Plane cannot open Mini Apps.",
        ))
        .build();
    dialog.add_response("close", &gettext("_Close"));
    dialog.present(Some(parent));
}

pub(crate) async fn open(
    parent: &impl IsA<gtk::Widget>,
    _bot: &model::User,
    _url: &str,
    _launch: Launch,
) {
    unavailable(parent);
}

pub(crate) async fn open_main(
    parent: &gtk::Widget,
    _bot: &model::User,
    _start_parameter: &str,
    _detached: bool,
) {
    unavailable(parent);
}

pub(crate) async fn open_named(
    parent: &gtk::Widget,
    _bot: &model::User,
    _short_name: &str,
    _start_parameter: &str,
    _detached: bool,
) {
    unavailable(parent);
}

#[cfg(test)]
pub(crate) fn gtk_check() {}
