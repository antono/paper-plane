//! Asks the user before the speech model is downloaded.

use adw::prelude::*;
use gettextrs::gettext;
use gtk::gio;
use gtk::glib;

use super::catalog;
use super::store::DownloadError;
use super::Store;
use crate::config;
use crate::i18n::gettext_f;
use crate::utils;

/// The languages of the models, in the order of the catalog.
pub(crate) fn languages_model() -> gtk::StringList {
    let titles: Vec<String> = catalog::MODELS.iter().map(catalog::Model::title).collect();
    gtk::StringList::new(&titles.iter().map(String::as_str).collect::<Vec<_>>())
}

/// The position of the chosen model in [`languages_model`].
pub(crate) fn selected_position() -> u32 {
    let selected = super::selected_model();
    catalog::MODELS
        .iter()
        .position(|model| model.id == selected.id)
        .unwrap_or_default() as u32
}

/// Remembers the model at `position` of [`languages_model`].
pub(crate) fn select_position(position: u32) {
    if let Some(model) = catalog::MODELS.get(position as usize) {
        if let Err(e) = gio::Settings::new(config::APP_ID).set_string("speech-model", model.id) {
            log::warn!("Failed to save the speech model: {e}");
        }
    }
}

/// Whether speech can be recognized. Without a model, the user is asked for
/// the languages, and the model is downloaded if they agree.
pub(crate) async fn ensure_model(widget: &impl IsA<gtk::Widget>) -> bool {
    if super::is_ready() {
        return true;
    }
    if Store::default().is_downloading() {
        show_toast(
            widget,
            gettext("The speech model is still being downloaded"),
        );
        return false;
    }

    let languages = adw::ComboRow::builder()
        .title(gettext("Languages"))
        .model(&languages_model())
        .selected(selected_position())
        .enable_search(true)
        .expression(gtk::StringObject::this_expression("string"))
        .search_match_mode(gtk::StringFilterMatchMode::Substring)
        .build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list.append(&languages);
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Download Speech Model?"))
        .body(question(languages.selected()))
        .extra_child(&list)
        .build();
    languages.connect_selected_notify(glib::clone!(
        #[weak]
        dialog,
        move |languages| dialog.set_body(&question(languages.selected()))
    ));
    dialog.add_responses(&[
        ("cancel", &gettext("_Cancel")),
        ("download", &gettext("_Download")),
    ]);
    dialog.set_default_response(Some("download"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("download", adw::ResponseAppearance::Suggested);

    if dialog.choose_future(Some(widget)).await != "download" {
        return false;
    }
    select_position(languages.selected());
    download(widget).await
}

/// What the user is asked, for the model at `position`.
fn question(position: u32) -> String {
    let size = catalog::MODELS
        .get(position as usize)
        .map_or(0, catalog::Model::download_size);
    gettext_f(
        "Speech is turned into text on this computer: what is said is not sent anywhere. This needs a model of about {size}, which is downloaded once from Hugging Face.",
        &[("size", &glib::format_size(size))],
    )
}

/// Downloads the chosen model and tells the user how it went.
pub(crate) async fn download(widget: &impl IsA<gtk::Widget>) -> bool {
    show_toast(widget, gettext("Downloading the speech model…"));
    match Store::default().download(super::selected_model()).await {
        Ok(()) => {
            show_toast(widget, gettext("The speech model is ready"));
            true
        }
        Err(DownloadError::Cancelled) => false,
        Err(DownloadError::Failed(error)) => {
            log::warn!("Failed to download the speech model: {error}");
            show_toast(
                widget,
                gettext_f(
                    "Failed to download the speech model: {error}",
                    &[("error", &error)],
                ),
            );
            false
        }
    }
}

/// Shows a toast, unless the widget is gone by now.
fn show_toast(widget: &impl IsA<gtk::Widget>, title: String) {
    if let Some(dialog) = widget
        .ancestor(adw::PreferencesDialog::static_type())
        .and_downcast::<adw::PreferencesDialog>()
    {
        dialog.add_toast(adw::Toast::new(&title));
    } else if widget.ancestor(adw::ToastOverlay::static_type()).is_some() {
        utils::show_toast(widget, title);
    }
}
