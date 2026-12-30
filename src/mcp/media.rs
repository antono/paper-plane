//! The files of messages: what is told about them, downloading them, and
//! which files of the computer may be sent.

use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use futures::future::Either;
use gtk::gio;
use gtk::glib;
use serde_json::json;
use serde_json::Value;
use tdlib::enums;
use tdlib::functions;
use tdlib::types;

/// The largest image given to a client as an image.
const MAX_IMAGE_SIZE: usize = 5 * 1024 * 1024;

/// The directories of the database of TDLib that hold downloaded media.
/// Everything else in it, such as the keys of the account, is private.
const MEDIA_DIRS: &[&str] = &[
    "animations",
    "documents",
    "music",
    "photos",
    "stickers",
    "video_notes",
    "videos",
    "voice",
];

/// The file of a message.
pub(super) struct Media<'a> {
    kind: &'static str,
    pub(super) file: &'a types::File,
    file_name: &'a str,
    mime_type: &'a str,
    size: Option<(i32, i32)>,
    duration: Option<i32>,
    speech: Option<&'a enums::SpeechRecognitionResult>,
}

impl<'a> Media<'a> {
    fn new(kind: &'static str, file: &'a types::File, mime_type: &'a str) -> Self {
        Self {
            kind,
            file,
            file_name: "",
            mime_type,
            size: None,
            duration: None,
            speech: None,
        }
    }

    pub(super) fn of_content(content: &'a enums::MessageContent) -> Option<Self> {
        use enums::MessageContent as C;
        Some(match content {
            C::MessagePhoto(c) => {
                let largest = c
                    .photo
                    .sizes
                    .iter()
                    .max_by_key(|size| i64::from(size.width) * i64::from(size.height))?;
                Self {
                    size: Some((largest.width, largest.height)),
                    ..Self::new("photo", &largest.photo, "image/jpeg")
                }
            }
            C::MessageVideo(c) => Self {
                file_name: &c.video.file_name,
                size: Some((c.video.width, c.video.height)),
                duration: Some(c.video.duration),
                ..Self::new("video", &c.video.video, &c.video.mime_type)
            },
            C::MessageDocument(c) => Self {
                file_name: &c.document.file_name,
                ..Self::new("document", &c.document.document, &c.document.mime_type)
            },
            C::MessageAudio(c) => Self {
                file_name: &c.audio.file_name,
                duration: Some(c.audio.duration),
                ..Self::new("audio", &c.audio.audio, &c.audio.mime_type)
            },
            C::MessageAnimation(c) => Self {
                file_name: &c.animation.file_name,
                size: Some((c.animation.width, c.animation.height)),
                duration: Some(c.animation.duration),
                ..Self::new("animation", &c.animation.animation, &c.animation.mime_type)
            },
            C::MessageVoiceNote(c) => Self {
                duration: Some(c.voice_note.duration),
                speech: c.voice_note.speech_recognition_result.as_ref(),
                ..Self::new("voice", &c.voice_note.voice, &c.voice_note.mime_type)
            },
            C::MessageVideoNote(c) => Self {
                size: Some((c.video_note.length, c.video_note.length)),
                duration: Some(c.video_note.duration),
                speech: c.video_note.speech_recognition_result.as_ref(),
                ..Self::new("video_note", &c.video_note.video, "video/mp4")
            },
            C::MessageSticker(c) => Self {
                size: Some((c.sticker.width, c.sticker.height)),
                ..Self::new(
                    "sticker",
                    &c.sticker.sticker,
                    match c.sticker.format {
                        enums::StickerFormat::Webp => "image/webp",
                        enums::StickerFormat::Tgs => "application/x-tgsticker",
                        enums::StickerFormat::Webm => "video/webm",
                    },
                )
            },
            _ => return None,
        })
    }

    pub(super) fn json(&self) -> Value {
        let mut value = json!({
            "kind": self.kind,
            "mime_type": self.mime_type,
            "size": self.file.size.max(self.file.expected_size),
        });
        if !self.file_name.is_empty() {
            value["file_name"] = self.file_name.into();
        }
        if let Some((width, height)) = self.size {
            value["width"] = width.into();
            value["height"] = height.into();
        }
        if let Some(duration) = self.duration {
            value["duration"] = duration.into();
        }
        if self.file.local.is_downloading_completed {
            value["path"] = self.file.local.path.clone().into();
        }
        if let Some(enums::SpeechRecognitionResult::Text(speech)) = self.speech {
            value["transcript"] = speech.text.clone().into();
        }
        value
    }

    /// The recognized speech, or why it was not recognized; None before.
    pub(super) fn transcript(&self) -> Option<Result<String, String>> {
        match self.speech? {
            enums::SpeechRecognitionResult::Text(speech) => Some(Ok(speech.text.clone())),
            enums::SpeechRecognitionResult::Error(e) => Some(Err(e.error.message.clone())),
            enums::SpeechRecognitionResult::Pending(_) => None,
        }
    }
}

/// Downloads a file, for at most `timeout`: a file that takes longer goes on
/// downloading, and is returned as far as it is.
pub(super) async fn download(
    file_id: i32,
    timeout: Duration,
    client_id: i32,
) -> Result<types::File, types::Error> {
    let download = futures::future::select(
        Box::pin(functions::download_file(file_id, 16, 0, 0, true, client_id)),
        Box::pin(glib::timeout_future(timeout)),
    )
    .await;
    let enums::File::File(file) = match download {
        Either::Left((result, _)) => result?,
        Either::Right(_) => functions::get_file(file_id, client_id).await?,
    };
    Ok(file)
}

/// The image at `path` as MCP image content, if it is an image that clients
/// can show.
pub(super) async fn image_content(path: String) -> Result<Value, String> {
    let read = gio::spawn_blocking(move || {
        let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        if size > MAX_IMAGE_SIZE as u64 {
            return Err(format!("larger than {MAX_IMAGE_SIZE} bytes"));
        }
        std::fs::read(&path).map_err(|e| e.to_string())
    });
    let data = read
        .await
        .map_err(|_| "it could not be read".to_owned())??;
    let mime_type = image_type(&data).ok_or("not a PNG, JPEG, GIF or WebP image")?;
    Ok(json!({
        "type": "image",
        "data": glib::base64_encode(&data).as_str(),
        "mimeType": mime_type,
    }))
}

/// The type of an image by its first bytes: its name comes from others.
fn image_type(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if data.starts_with(b"GIF8") {
        Some("image/gif")
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

/// The real path of a file to send, if it may be sent.
pub(super) fn file_to_send(path: &str, data_dir: &Path) -> Result<String, String> {
    if !Path::new(path).is_absolute() {
        return Err(format!("{path}: give the absolute path of the file"));
    }
    let real = std::fs::canonicalize(path).map_err(|e| {
        let hint = if Path::new("/.flatpak-info").exists() {
            ". Paper Plane runs in Flatpak and sees only the files it was given access to"
        } else {
            ""
        };
        format!("{path}: {e}{hint}")
    })?;
    // First of all, so that the answer tells nothing about such a file.
    let data_dir = std::fs::canonicalize(data_dir).unwrap_or_else(|_| PathBuf::from(data_dir));
    if !may_be_sent(&real, &data_dir) {
        return Err(format!(
            "{path} is in a hidden or private directory, which may hold keys and passwords: Paper Plane does not send such files for MCP clients. If the user wants to send it, copy it elsewhere first."
        ));
    }
    let metadata = std::fs::metadata(&real).map_err(|e| format!("{path}: {e}"))?;
    if !metadata.is_file() {
        return Err(format!("{path} is not a file"));
    }
    if metadata.len() == 0 {
        return Err(format!("{path} is empty"));
    }
    real.into_os_string()
        .into_string()
        .map_err(|_| format!("{path} is not valid Unicode"))
}

/// Whether the file at the real path `path` may be sent: not one in a hidden
/// directory or with a hidden name, where keys and passwords are, nor one of
/// the data of Paper Plane but the media it downloaded.
fn may_be_sent(path: &Path, data_dir: &Path) -> bool {
    if let Ok(inside) = path.strip_prefix(data_dir) {
        // <database>/<kind of media>/<file>
        let mut components = inside.components().skip(1);
        let is_media = components
            .next()
            .and_then(|dir| dir.as_os_str().to_str())
            .is_some_and(|dir| MEDIA_DIRS.contains(&dir));
        return is_media && components.next().is_some();
    }
    !path
        .components()
        .any(|c| matches!(c, Component::Normal(name) if name.to_string_lossy().starts_with('.')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_files_are_not_sent() {
        let data = Path::new("/home/user/.local/share/paper-plane");
        let sent = |path: &str| may_be_sent(Path::new(path), data);
        assert!(sent("/home/user/Pictures/137.png"));
        assert!(sent("/tmp/report.pdf"));
        assert!(!sent("/home/user/.ssh/id_ed25519"));
        assert!(!sent("/home/user/Code/project/.env"));
        // The database holds the keys of the account; its media can be sent.
        assert!(sent(
            "/home/user/.local/share/paper-plane/db0/photos/137.jpg"
        ));
        assert!(!sent("/home/user/.local/share/paper-plane/db0/td.binlog"));
        assert!(!sent("/home/user/.local/share/paper-plane/db0/photos"));
        assert!(!sent("/home/user/.local/share/paper-plane/archive.db"));
    }

    #[test]
    fn links_to_private_files_are_not_sent() {
        let dir = temp_dir::TempDir::new().unwrap();
        let hidden = dir.path().join(".keys");
        std::fs::create_dir(&hidden).unwrap();
        std::fs::write(hidden.join("key"), "137").unwrap();
        let link = dir.path().join("photo.png");
        std::os::unix::fs::symlink(hidden.join("key"), &link).unwrap();
        let data = dir.path().join("data");
        let error = file_to_send(link.to_str().unwrap(), &data).unwrap_err();
        assert!(error.contains("hidden or private"), "{error}");

        let file = dir.path().join("note.txt");
        std::fs::write(&file, "").unwrap();
        let file = file.to_str().unwrap();
        assert!(file_to_send(file, &data).unwrap_err().contains("empty"));
        std::fs::write(file, "137").unwrap();
        assert!(file_to_send(file, &data).is_ok());
        assert!(file_to_send("note.txt", &data).is_err());
    }

    #[test]
    fn images_are_known_by_their_content() {
        assert_eq!(image_type(b"\x89PNG\r\n\x1a\n137"), Some("image/png"));
        assert_eq!(image_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(image_type(b"<svg></svg>"), None);
    }
}
