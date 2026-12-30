//! Speech recognition on this computer: the transcripts of voice messages and
//! the dictation of new ones.
//!
//! The recognizer is tinyasr (`crates/tinyasr`), whose models are downloaded
//! once, when the user agrees to it (see [`dialog`]). The audio never leaves
//! the computer.

#[cfg_attr(not(feature = "speech"), path = "audio_stub.rs")]
pub(crate) mod audio;
pub(crate) mod catalog;
pub(crate) mod dialog;
mod engine;
pub(crate) mod store;

use std::cell::Cell;

use gtk::gio;
use gtk::prelude::*;

pub(crate) use self::engine::dictate;
pub(crate) use self::engine::transcribe;
pub(crate) use self::engine::Dictation;
pub(crate) use self::engine::DictationEvent;
pub(crate) use self::store::Store;
use crate::config;

/// Whether this build can recognize speech at all.
pub(crate) const IS_AVAILABLE: bool = cfg!(feature = "speech");

/// Why there is no text.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("the speech model is not downloaded")]
    NoModel,
    #[error("{0}")]
    Model(String),
    #[error("{0}")]
    Audio(String),
}

thread_local! {
    /// Whether the end-to-end tests recognize a fixed text, without a model
    /// and a microphone.
    static IS_FAKE: Cell<bool> = const { Cell::new(false) };
}

/// Makes the recognizer give a fixed text, for the automation.
pub(crate) fn set_fake(is_fake: bool) {
    IS_FAKE.set(is_fake);
}

fn is_fake() -> bool {
    IS_FAKE.get()
}

/// The model chosen in the preferences, or else the one for the languages of
/// the system.
pub(crate) fn selected_model() -> &'static catalog::Model {
    let id = gio::Settings::new(config::APP_ID).string("speech-model");
    catalog::model(&id).unwrap_or_else(|| catalog::model_for_locales(&gtk::glib::language_names()))
}

/// The language that is spoken, if it is chosen in the preferences and known
/// to `model`.
fn selected_language(model: &catalog::Model) -> Option<String> {
    let language = gio::Settings::new(config::APP_ID).string("speech-language");
    model
        .languages()
        .any(|known| known == language)
        .then(|| language.into())
}

/// Whether speech can be recognized without a download.
pub(crate) fn is_ready() -> bool {
    is_fake() || Store::default().is_installed(selected_model())
}
