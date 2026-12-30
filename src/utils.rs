use std::future::Future;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::OnceLock;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use image::ImageReader;
use regex::Regex;
use thiserror::Error;

use crate::config;
use crate::i18n::gettext_f;
use crate::APPLICATION_OPTS;
use crate::TEMP_DIR;

fn protocol_re() -> &'static Regex {
    static PROTOCOL_RE: OnceLock<Regex> = OnceLock::new();
    PROTOCOL_RE.get_or_init(|| Regex::new(r"^\w+://").unwrap())
}

#[derive(Debug)]
pub(crate) struct PaperPlaneSettings(gio::Settings);

impl Default for PaperPlaneSettings {
    fn default() -> Self {
        Self(gio::Settings::new(config::APP_ID))
    }
}

impl Deref for PaperPlaneSettings {
    type Target = gio::Settings;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\'', "&apos;")
        .replace('"', "&quot;")
}

/// Replace variables in the given string with the given dictionary.
///
/// The expected format to replace is `{name}`, where `name` is the first string
/// in the dictionary entry tuple.
// Function taken from Fractal: https://gitlab.gnome.org/GNOME/fractal/-/blob/main/src/utils.rs
pub(crate) fn freplace(s: String, args: &[(&str, &str)]) -> String {
    let mut s = s;
    for (k, v) in args {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

/// Forces emoji presentation for the given emoji by appending the variation
/// selector-16 (U+FE0F) if the emoji doesn't already have an explicit
/// presentation.
///
/// Some emoji like ❤ (U+2764) default to text presentation and would otherwise
/// be rendered as monochrome glyphs by Pango.
pub(crate) fn emoji_string(emoji: &str) -> String {
    if emoji.contains('\u{FE0E}') || emoji.contains('\u{FE0F}') {
        emoji.to_string()
    } else {
        format!("{emoji}\u{FE0F}")
    }
}

pub(crate) fn linkify(text: &str) -> String {
    if !protocol_re().is_match(text) {
        format!("http://{text}")
    } else {
        text.to_string()
    }
}

/// The link of a mention. It differs from a `https://t.me/…` link in the text,
/// so that the menu of a message can offer to copy the username.
pub(crate) fn username_link(username: &str) -> String {
    format!("tg://resolve?domain={username}")
}

/// The link of a mention of a user without a username.
pub(crate) fn user_link(user_id: i64) -> String {
    format!("tg://user?id={user_id}")
}

/// The Pango tags of an entity whose unescaped text is `text`, and whether
/// they make a link.
fn entity_tags(
    text: &str,
    entity: &tdlib::enums::TextEntityType,
) -> Option<(String, &'static str, bool)> {
    use tdlib::enums::TextEntityType::*;

    let link = |uri: &str| Some((format!("<a href='{}'>", escape(uri)), "</a>", true));
    let tag = |open: &str, close| Some((open.to_owned(), close, false));

    match entity {
        Url => link(&linkify(text)),
        EmailAddress => link(&format!("mailto:{text}")),
        PhoneNumber => link(&format!("tel:{text}")),
        TextUrl(data) => link(&data.url),
        Mention => link(&username_link(text.trim_start_matches('@'))),
        MentionName(data) => link(&user_link(data.user_id)),
        Bold => tag("<b>", "</b>"),
        Italic => tag("<i>", "</i>"),
        Underline => tag("<u>", "</u>"),
        Strikethrough => tag("<s>", "</s>"),
        Code | Pre | PreCode(_) => tag("<tt>", "</tt>"),
        _ => None,
    }
}

/// Renders a text with its entities into Pango markup.
///
/// The entities come sorted by their offset, the outer ones first, and may be
/// nested in each other.
pub(crate) fn parse_formatted_text(formatted_text: tdlib::types::FormattedText) -> String {
    struct Open {
        end: usize,
        close: &'static str,
        is_link: bool,
    }

    let mut entities = formatted_text.entities.iter().peekable();
    let mut open: Vec<Open> = vec![];
    let mut output = String::new();

    // TDLib counts the offset and length in UTF-16 code units, not in code
    // points.
    let mut offset = 0;

    for (index, c) in formatted_text.text.char_indices() {
        while let Some(entity) = open.pop_if(|entity| entity.end <= offset) {
            output.push_str(entity.close);
        }

        while let Some(entity) = entities.next_if(|entity| entity.offset as usize <= offset) {
            // Tags can not overlap: an entity ends with the one around it.
            let end = (entity.offset + entity.length) as usize;
            let end = open.last().map_or(end, |outer| end.min(outer.end));
            if end <= offset {
                continue;
            }

            let text = utf16_prefix(&formatted_text.text[index..], end - offset);
            if let Some((tag, close, is_link)) = entity_tags(text, &entity.r#type) {
                // Pango has no links in links.
                if is_link && open.iter().any(|outer| outer.is_link) {
                    continue;
                }
                output.push_str(&tag);
                open.push(Open {
                    end,
                    close,
                    is_link,
                });
            }
        }

        output.push_str(&escape(c.encode_utf8(&mut [0; 4])));
        offset += c.len_utf16();
    }

    while let Some(entity) = open.pop() {
        output.push_str(entity.close);
    }

    output
}

/// The beginning of `text` that is `length` UTF-16 code units long.
fn utf16_prefix(text: &str, length: usize) -> &str {
    let mut units = 0;
    let end = text
        .char_indices()
        .find(|(_, c)| {
            let reached = units >= length;
            units += c.len_utf16();
            reached
        })
        .map_or(text.len(), |(index, _)| index);
    &text[..end]
}

pub(crate) fn human_friendly_duration(mut seconds: i32) -> String {
    let hours = seconds / (60 * 60);
    if hours > 0 {
        seconds %= 60 * 60;
        let minutes = seconds / 60;
        if minutes > 0 {
            seconds %= 60;
            gettext_f(
                "{hours} h {minutes} min {seconds} s",
                &[
                    ("hours", &hours.to_string()),
                    ("minutes", &minutes.to_string()),
                    ("seconds", &seconds.to_string()),
                ],
            )
        } else {
            gettext_f(
                "{hours} h {seconds} s",
                &[
                    ("hours", &hours.to_string()),
                    ("seconds", &seconds.to_string()),
                ],
            )
        }
    } else {
        let minutes = seconds / 60;
        if minutes > 0 {
            seconds %= 60;
            if seconds > 0 {
                gettext_f(
                    "{minutes} min {seconds} s",
                    &[
                        ("minutes", &minutes.to_string()),
                        ("seconds", &seconds.to_string()),
                    ],
                )
            } else {
                gettext_f("{minutes} min", &[("minutes", &minutes.to_string())])
            }
        } else {
            gettext_f("{seconds} s", &[("seconds", &seconds.to_string())])
        }
    }
}

/// Returns the Paper Plane data directory (e.g. /home/bob/.local/share/paper-plane).
pub(crate) fn data_dir() -> &'static PathBuf {
    &APPLICATION_OPTS.get().unwrap().data_dir
}

/// Returns the Paper Plane temp directory (e.g. /tmp/paper-plane2-0).
pub(crate) fn temp_dir() -> Option<&'static PathBuf> {
    TEMP_DIR.get()
}

/// Spawn a future on the thread-default `MainContext`
pub(crate) fn spawn<F: Future<Output = ()> + 'static>(fut: F) {
    // The thread-default context is the global default one in the
    // application; unit tests push their own one (see
    // `model::test_support::isolated`).
    let ctx = glib::MainContext::ref_thread_default();
    ctx.spawn_local(fut);
}

/// Run a future on the default `MainContext` and block until finished
pub(crate) fn block_on<F: Future>(fut: F) -> F::Output {
    let ctx = glib::MainContext::default();
    ctx.block_on(fut)
}

#[derive(Error, Debug)]
pub(crate) enum DecodeError {
    #[error("I/O error: {0:?}")]
    IoError(std::io::Error),
    #[error("Image decoding error: {0:?}")]
    ImageError(image::error::ImageError),
    #[error("Decoding for this image format is not currently implemented")]
    Unimplemented,
}

pub(crate) fn decode_image_from_path(path: &str) -> Result<gdk::MemoryTexture, DecodeError> {
    use image::DynamicImage::*;

    let dynamic_image = ImageReader::open(path)
        .map_err(DecodeError::IoError)?
        .decode()
        .map_err(DecodeError::ImageError)?;
    let (memory_format, layout, data) = match dynamic_image {
        ImageLuma8(_) => {
            let buffer = dynamic_image.to_rgb8();
            (
                gdk::MemoryFormat::R8g8b8,
                buffer.sample_layout(),
                buffer.into_raw(),
            )
        }
        ImageLumaA8(_) => {
            let buffer = dynamic_image.to_rgba8();
            (
                gdk::MemoryFormat::R8g8b8a8,
                buffer.sample_layout(),
                buffer.into_raw(),
            )
        }
        ImageRgb8(buffer) => (
            gdk::MemoryFormat::R8g8b8,
            buffer.sample_layout(),
            buffer.into_raw(),
        ),
        ImageRgba8(buffer) => (
            gdk::MemoryFormat::R8g8b8a8,
            buffer.sample_layout(),
            buffer.into_raw(),
        ),
        _ => return Err(DecodeError::Unimplemented),
    };

    let bytes = glib::Bytes::from_owned(data);
    let texture = gdk::MemoryTexture::new(
        layout.width as i32,
        layout.height as i32,
        memory_format,
        &bytes,
        layout.height_stride,
    );

    Ok(texture)
}

/// Returns a texture for the given minithumbnail, or `None` if it could not
/// be decoded.
pub(crate) fn texture_from_minithumbnail(
    minithumbnail: &tdlib::types::Minithumbnail,
) -> Option<gdk::Texture> {
    gdk::Texture::from_bytes(&glib::Bytes::from_owned(glib::base64_decode(
        &minithumbnail.data,
    )))
    .ok()
}

/// Returns the photo size that should be loaded for the given scale factor.
///
/// See https://core.telegram.org/api/files#image-thumbnail-types for more
/// information about photo sizes.
pub(crate) fn photo_size_for_scale_factor(
    sizes: &[tdlib::types::PhotoSize],
    scale_factor: i32,
) -> Option<tdlib::types::PhotoSize> {
    let last = || sizes.last().cloned();

    if scale_factor > 2 {
        return last();
    }

    let type_ = if scale_factor > 1 { "y" } else { "x" };

    sizes
        .iter()
        .find(|s| s.r#type == type_)
        .cloned()
        .or_else(last)
}

pub(crate) fn show_toast<W: IsA<gtk::Widget>>(widget: &W, title: impl Into<glib::GString>) {
    widget
        .ancestor(adw::ToastOverlay::static_type())
        .unwrap()
        .downcast::<adw::ToastOverlay>()
        .unwrap()
        .add_toast(
            adw::Toast::builder()
                .title(title)
                .timeout(3)
                .priority(adw::ToastPriority::High)
                .build(),
        );
}

pub(crate) fn ancestor<W: IsA<gtk::Widget>, T: IsA<gtk::Widget>>(widget: &W) -> T {
    widget
        .ancestor(T::static_type())
        .and_downcast::<T>()
        .unwrap()
}

pub(crate) fn unparent_children<W: IsA<gtk::Widget>>(widget: &W) {
    let mut child = widget.first_child();
    while let Some(child_) = child {
        child = child_.next_sibling();
        child_.unparent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The markup of `text` with entities as (offset, length, type).
    fn formatted(text: &str, entities: Vec<(i32, i32, tdlib::enums::TextEntityType)>) -> String {
        let markup = parse_formatted_text(tdlib::types::FormattedText {
            text: text.to_owned(),
            entities: entities
                .into_iter()
                .map(|(offset, length, r#type)| tdlib::types::TextEntity {
                    offset,
                    length,
                    r#type,
                })
                .collect(),
        });
        gtk::pango::parse_markup(
            &markup
                .replace("<a href", "<span lang")
                .replace("</a>", "</span>"),
            '\0',
        )
        .expect("valid markup");
        markup
    }

    #[test]
    fn mentions_are_links() {
        use tdlib::enums::TextEntityType::*;

        assert_eq!(
            formatted(
                "hi @user137, Ann & co",
                vec![
                    (3, 8, Mention),
                    (
                        13,
                        3,
                        MentionName(tdlib::types::TextEntityTypeMentionName { user_id: 137 })
                    ),
                ]
            ),
            "hi <a href='tg://resolve?domain=user137'>@user137</a>, \
             <a href='tg://user?id=137'>Ann</a> &amp; co"
        );
    }

    #[test]
    fn entities_are_nested() {
        use tdlib::enums::TextEntityType::*;

        // In the middle and at the end of the outer entity, after an emoji
        // of two UTF-16 code units, and with the same offset.
        assert_eq!(
            formatted(
                "😀ab cd ef",
                vec![(2, 8, Bold), (5, 2, Italic), (8, 2, Code)]
            ),
            "😀<b>ab <i>cd</i> <tt>ef</tt></b>"
        );
        assert_eq!(
            formatted("abcd", vec![(0, 4, Bold), (0, 2, Italic)]),
            "<b><i>ab</i>cd</b>"
        );
        // An entity without markup does not get in the way of the inner ones.
        assert_eq!(
            formatted("a bold z", vec![(0, 8, BlockQuote), (2, 4, Bold)]),
            "a <b>bold</b> z"
        );
        // Neither links in links nor overlapping entities make invalid markup.
        assert_eq!(
            formatted("x.org", vec![(0, 5, Url), (0, 5, Url)]),
            "<a href='http://x.org'>x.org</a>"
        );
        assert_eq!(
            formatted("abcd", vec![(0, 3, Bold), (2, 2, Italic)]),
            "<b>ab<i>c</i></b>d"
        );
    }

    fn size(type_: &str, width: i32) -> tdlib::types::PhotoSize {
        tdlib::types::PhotoSize {
            r#type: type_.to_owned(),
            photo: tdlib::types::File {
                id: width,
                size: 0,
                expected_size: 0,
                local: tdlib::types::LocalFile {
                    path: String::new(),
                    can_be_downloaded: true,
                    can_be_deleted: false,
                    is_downloading_active: false,
                    is_downloading_completed: false,
                    download_offset: 0,
                    downloaded_prefix_size: 0,
                    downloaded_size: 0,
                },
                remote: tdlib::types::RemoteFile {
                    id: String::new(),
                    unique_id: String::new(),
                    is_uploading_active: false,
                    is_uploading_completed: true,
                    uploaded_size: 0,
                },
            },
            width,
            height: width,
            progressive_sizes: vec![],
        }
    }

    fn picked(sizes: &[tdlib::types::PhotoSize], scale: i32) -> Option<String> {
        photo_size_for_scale_factor(sizes, scale).map(|s| s.r#type)
    }

    #[test]
    fn emoji_are_shown_in_colour() {
        // U+FE0F asks for the emoji presentation, so emoji are drawn in
        // colour; an explicit presentation is kept.
        assert_eq!(emoji_string("👍"), "👍\u{FE0F}");
        assert_eq!(emoji_string("❤\u{FE0F}"), "❤\u{FE0F}");
        assert_eq!(emoji_string("❤\u{FE0E}"), "❤\u{FE0E}");
    }

    #[test]
    fn photo_sizes_for_scale_factors() {
        let sizes = [
            size("m", 320),
            size("x", 800),
            size("y", 1280),
            size("w", 2560),
        ];
        assert_eq!(picked(&sizes, 1).as_deref(), Some("x"));
        assert_eq!(picked(&sizes, 2).as_deref(), Some("y"));
        assert_eq!(picked(&sizes, 3).as_deref(), Some("w"));

        // Without the wanted type, the largest size is used.
        let small = [size("s", 90), size("m", 320)];
        assert_eq!(picked(&small, 1).as_deref(), Some("m"));
        assert_eq!(picked(&[], 1), None);
    }
}

/// Checks of the media helpers that need GTK, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_check() {
    eprintln!("minithumbnail textures");

    let pixels = glib::Bytes::from_owned(vec![255u8, 0, 0, 255]);
    let png =
        gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &pixels, 4).save_to_png_bytes();
    let minithumbnail = |data: String| tdlib::types::Minithumbnail {
        width: 1,
        height: 1,
        data,
    };

    let texture = texture_from_minithumbnail(&minithumbnail(glib::base64_encode(&png).into()))
        .expect("a valid image");
    assert_eq!((texture.width(), texture.height()), (1, 1));
    assert!(texture_from_minithumbnail(&minithumbnail("not an image".into())).is_none());
}
