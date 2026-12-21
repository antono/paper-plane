//! Saving the files of messages (photos, videos, GIFs, documents, audio) to a
//! place on disk that the user picks.

use adw::prelude::*;
use gettextrs::gettext;
use gtk::gio;
use gtk::glib;

use crate::model;
use crate::utils;

/// A file of a message that can be saved, with the name suggested for it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SavableFile {
    pub(crate) file_id: i32,
    pub(crate) name: String,
}

/// The file of the given message content that "Save" stores, if any.
///
/// Photos are saved in their largest size. Files without a name of their own
/// get one from their kind and the date of the message, like
/// `photo_2026-12-21_10-30-00.jpg`.
pub(crate) fn savable_file(
    content: &tdlib::enums::MessageContent,
    date: i32,
) -> Option<SavableFile> {
    use tdlib::enums::MessageContent::*;

    let (file, own_name, prefix, extension) = match content {
        MessagePhoto(data) => (&data.photo.sizes.last()?.photo, "", "photo", ".jpg"),
        MessageVideo(data) => (
            &data.video.video,
            data.video.file_name.as_str(),
            "video",
            ".mp4",
        ),
        MessageAnimation(data) => (
            &data.animation.animation,
            data.animation.file_name.as_str(),
            "animation",
            ".mp4",
        ),
        MessageDocument(data) => (
            &data.document.document,
            data.document.file_name.as_str(),
            "file",
            "",
        ),
        MessageAudio(data) => (
            &data.audio.audio,
            data.audio.file_name.as_str(),
            "audio",
            ".mp3",
        ),
        MessageVoiceNote(data) => (&data.voice_note.voice, "", "voice", ".ogg"),
        MessageVideoNote(data) => (&data.video_note.video, "", "video_note", ".mp4"),
        _ => return None,
    };

    let name = if own_name.trim().is_empty() {
        format!("{prefix}_{}{extension}", timestamp(date))
    } else {
        own_name.to_owned()
    };

    Some(SavableFile {
        file_id: file.id,
        name,
    })
}

/// The file of the given message that "Save" stores, if any.
pub(crate) fn message_savable_file(message: &model::Message) -> Option<SavableFile> {
    savable_file(&message.content().0, message.date())
}

/// The date of a message as it is used in file names.
fn timestamp(date: i32) -> String {
    glib::DateTime::from_unix_local(date.into())
        .and_then(|date| date.format("%Y-%m-%d_%H-%M-%S"))
        .map(|date| date.to_string())
        .unwrap_or_else(|_| date.to_string())
}

/// Asks the user where to save the file, downloads it if it isn't yet and
/// copies it there. The result is reported with a toast.
pub(crate) fn save(
    widget: &impl IsA<gtk::Widget>,
    session: &model::ClientStateSession,
    file: SavableFile,
) {
    // The widget may leave the window while the file is downloaded (a row of
    // the history is recycled, the viewer is closed), so the overlay of the
    // toasts and the window are taken now.
    let toast_overlay = widget
        .ancestor(adw::ToastOverlay::static_type())
        .and_downcast::<adw::ToastOverlay>();
    let window = widget.root().and_downcast::<gtk::Window>();
    let session = session.clone();

    utils::spawn(async move {
        let toast = |title: String| {
            if let Some(overlay) = &toast_overlay {
                overlay.add_toast(adw::Toast::builder().title(title).timeout(3).build());
            }
        };

        let dialog = gtk::FileDialog::builder()
            .title(gettext("Save File"))
            .initial_name(file.name.as_str())
            .modal(true)
            .build();
        let Ok(destination) = dialog.save_future(window.as_ref()).await else {
            return;
        };

        let downloaded = match session.download_file(file.file_id).await {
            Ok(downloaded) if downloaded.local.is_downloading_completed => downloaded,
            Ok(_) => {
                toast(gettext("Could not download the file"));
                return;
            }
            Err(e) => {
                log::warn!("Error downloading a file to save: {e:?}");
                toast(gettext("Could not download the file"));
                return;
            }
        };

        let source = gio::File::for_path(&downloaded.local.path);
        let (copy, _progress) = source.copy_future(
            &destination,
            gio::FileCopyFlags::OVERWRITE,
            glib::Priority::DEFAULT,
        );
        match copy.await {
            Ok(()) => toast(gettext("File saved")),
            Err(e) => {
                log::warn!("Error saving a file: {e}");
                toast(gettext("Could not save the file"));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::test_support::*;

    #[test]
    fn documents_keep_their_name() {
        let content =
            tdlib::enums::MessageContent::MessageDocument(tdlib::types::MessageDocument {
                document: tdlib::types::Document {
                    file_name: "report 137.pdf".to_owned(),
                    mime_type: "application/pdf".to_owned(),
                    minithumbnail: None,
                    thumbnail: None,
                    document: file(137),
                },
                caption: formatted_text(""),
            });
        assert_eq!(
            savable_file(&content, 0),
            Some(SavableFile {
                file_id: 137,
                name: "report 137.pdf".to_owned(),
            })
        );
    }

    #[test]
    fn photos_get_a_name_from_the_date() {
        let saved = savable_file(&photo(""), 137).unwrap();
        assert_eq!(saved.file_id, 1);
        assert!(saved.name.starts_with("photo_"), "{}", saved.name);
        assert!(saved.name.ends_with(".jpg"), "{}", saved.name);
    }

    #[test]
    fn text_has_nothing_to_save() {
        assert_eq!(savable_file(&text("137"), 0), None);
    }
}
