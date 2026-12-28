use std::cell::Cell;
use std::cell::OnceCell;
use std::cell::RefCell;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use glib::clone;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::CompositeTemplate;

use crate::i18n::ngettext_f;
use crate::model;
use crate::ui;

/// The most messages of one album.
const ALBUM_SIZE: usize = 10;
/// The longest sum of the width and the height of a photo, and its longest
/// ratio of them: Telegram takes other images only as files.
const PHOTO_MAX_DIMENSIONS: i32 = 10000;
const PHOTO_MAX_RATIO: i32 = 20;
/// How long the reading of the metadata of a video or an audio file may take.
const PROBE_TIMEOUT_SECONDS: u64 = 5;

/// What a file is sent as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileKind {
    Photo,
    Video,
    Audio,
    Document,
}

impl FileKind {
    /// What a file of the mime type is sent as, unless as a file.
    fn from_mime(mime: &str) -> Self {
        match mime {
            "image/png" | "image/jpeg" => Self::Photo,
            // What the Telegram applications play
            "video/mp4" | "video/quicktime" | "video/webm" => Self::Video,
            _ if mime.starts_with("audio/") => Self::Audio,
            _ => Self::Document,
        }
    }

    /// What the file at `path` is sent as, by its name.
    fn of_path(path: &str) -> Self {
        let (content_type, _) = gio::content_type_guess(Some(path), None::<&[u8]>);
        gio::content_type_get_mime_type(&content_type)
            .map_or(Self::Document, |mime| Self::from_mime(&mime))
    }

    /// Photos and videos make an album together, files and audio files only
    /// with their like.
    fn album_class(self) -> u8 {
        match self {
            Self::Photo | Self::Video => 0,
            Self::Audio => 1,
            Self::Document => 2,
        }
    }
}

/// Whether Telegram takes an image of this size as a photo. An unknown size
/// (0) is left to TDLib.
fn photo_size_fits(width: i32, height: i32) -> bool {
    if width <= 0 || height <= 0 {
        return true;
    }
    width + height <= PHOTO_MAX_DIMENSIONS
        && width <= height * PHOTO_MAX_RATIO
        && height <= width * PHOTO_MAX_RATIO
}

/// The messages to send the files of these kinds with, as the ranges of their
/// positions: neighbours that can share an album do, up to its size.
fn message_groups(kinds: &[FileKind]) -> Vec<std::ops::Range<usize>> {
    let mut groups: Vec<std::ops::Range<usize>> = vec![];
    for (position, kind) in kinds.iter().enumerate() {
        match groups.last_mut() {
            Some(group)
                if group.len() < ALBUM_SIZE
                    && kinds[group.start].album_class() == kind.album_class() =>
            {
                group.end = position + 1;
            }
            _ => groups.push(position..position + 1),
        }
    }
    groups
}

/// What is known of a file to send besides its path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MediaInfo {
    width: i32,
    height: i32,
    /// In seconds
    duration: i32,
    title: String,
    performer: String,
}

/// Reads the size, the duration and the tags of a video or an audio file
/// with GStreamer. Blocks, up to `PROBE_TIMEOUT_SECONDS`; what can not be
/// read stays empty.
fn probe_media(path: &str) -> MediaInfo {
    use gst::prelude::*;

    let mut info = MediaInfo::default();
    if let Err(e) = gst::init() {
        log::warn!("Failed to initialize GStreamer: {e}");
        return info;
    }
    let Ok(uri) = glib::filename_to_uri(path, None) else {
        return info;
    };
    let sink = |name| gst::ElementFactory::make("fakesink").name(name).build();
    let (Ok(video_sink), Ok(audio_sink)) = (sink("video"), sink("audio")) else {
        return info;
    };
    let Ok(playbin) = gst::ElementFactory::make("playbin")
        .property("uri", uri.as_str())
        .property("video-sink", &video_sink)
        .property("audio-sink", &audio_sink)
        .build()
    else {
        log::warn!("No playbin element of GStreamer to read {path}");
        return info;
    };

    let prerolled = playbin.set_state(gst::State::Paused).is_ok()
        && playbin
            .state(gst::ClockTime::from_seconds(PROBE_TIMEOUT_SECONDS))
            .0
            .is_ok();
    if prerolled {
        if let Some(duration) = playbin.query_duration::<gst::ClockTime>() {
            info.duration = i32::try_from(duration.seconds()).unwrap_or(0);
        }
        let caps = playbin
            .emit_by_name::<Option<gst::Pad>>("get-video-pad", &[&0i32])
            .and_then(|pad| pad.current_caps());
        if let Some(structure) = caps.as_ref().and_then(|caps| caps.structure(0)) {
            info.width = structure.get("width").unwrap_or(0);
            info.height = structure.get("height").unwrap_or(0);
        }
        let video_tags = playbin.emit_by_name::<Option<gst::TagList>>("get-video-tags", &[&0i32]);
        // A video of a phone is often stored on its side.
        let on_its_side = video_tags
            .as_ref()
            .and_then(|tags| tags.get::<gst::tags::ImageOrientation>())
            .is_some_and(|orientation| matches!(orientation.get(), "rotate-90" | "rotate-270"));
        if on_its_side {
            std::mem::swap(&mut info.width, &mut info.height);
        }
        if let Some(tags) = playbin.emit_by_name::<Option<gst::TagList>>("get-audio-tags", &[&0i32])
        {
            if let Some(title) = tags.get::<gst::tags::Title>() {
                info.title = title.get().to_owned();
            }
            if let Some(artist) = tags.get::<gst::tags::Artist>() {
                info.performer = artist.get().to_owned();
            }
        }
    } else {
        log::warn!("Could not read the metadata of {path}");
    }
    let _ = playbin.set_state(gst::State::Null);

    info
}

/// A file to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SendFile {
    path: String,
    kind: FileKind,
    info: MediaInfo,
}

impl SendFile {
    /// The file at `path`, as what its name and, for an image, its size tell.
    pub(crate) fn new(path: String) -> Self {
        let mut kind = FileKind::of_path(&path);
        let mut info = MediaInfo::default();
        if kind == FileKind::Photo {
            // Only the header of the file is read.
            if let Some((_, width, height)) = gtk::gdk_pixbuf::Pixbuf::file_info(&path) {
                (info.width, info.height) = (width, height);
            }
            if !photo_size_fits(info.width, info.height) {
                kind = FileKind::Document;
            }
        }
        Self { path, kind, info }
    }

    /// Reads the size, the duration and the tags of a video or an audio file,
    /// unless it is sent as a file.
    pub(crate) async fn probe(&mut self, as_file: bool) {
        if matches!(self.kind_sent(as_file), FileKind::Video | FileKind::Audio) {
            let path = self.path.clone();
            // GStreamer blocks while it reads a file.
            if let Ok(info) = gio::spawn_blocking(move || probe_media(&path)).await {
                self.info = info;
            }
        }
    }

    pub(crate) fn is_audio(&self) -> bool {
        self.kind == FileKind::Audio
    }

    /// The content of a voice message of the audio file.
    pub(crate) fn voice_note(
        &self,
        caption: Option<tdlib::types::FormattedText>,
    ) -> tdlib::enums::InputMessageContent {
        let voice_note = tdlib::enums::InputFile::Local(tdlib::types::InputFileLocal {
            path: self.path.clone(),
        });
        #[cfg(tdlib_1_8_69)]
        let content = tdlib::types::InputMessageVoiceNote {
            voice_note: tdlib::types::InputVoiceNote {
                voice_note,
                duration: self.info.duration,
                waveform: String::new(),
            },
            caption,
            self_destruct_type: None,
        };
        #[cfg(not(tdlib_1_8_69))]
        let content = tdlib::types::InputMessageVoiceNote {
            voice_note,
            duration: self.info.duration,
            waveform: String::new(),
            caption,
            self_destruct_type: None,
        };
        tdlib::enums::InputMessageContent::InputMessageVoiceNote(content)
    }

    /// What the file is sent as when photos and videos are sent as files.
    fn kind_sent(&self, as_file: bool) -> FileKind {
        match self.kind {
            FileKind::Photo | FileKind::Video if as_file => FileKind::Document,
            kind => kind,
        }
    }

    /// The content of the message of the file. In an album the type of a
    /// document is not detected, which would take it out of the album.
    fn content(
        &self,
        as_file: bool,
        in_album: bool,
        caption: Option<tdlib::types::FormattedText>,
    ) -> tdlib::enums::InputMessageContent {
        use tdlib::enums::*;
        use tdlib::types::*;

        let file = InputFile::Local(InputFileLocal {
            path: self.path.clone(),
        });
        let info = &self.info;

        match self.kind_sent(as_file) {
            FileKind::Photo => InputMessageContent::InputMessagePhoto(InputMessagePhoto {
                photo: tdlib::types::InputPhoto {
                    photo: file,
                    thumbnail: None,
                    video: None,
                    added_sticker_file_ids: vec![],
                    width: info.width,
                    height: info.height,
                },
                caption,
                show_caption_above_media: false,
                self_destruct_type: None,
                has_spoiler: false,
            }),
            FileKind::Video => InputMessageContent::InputMessageVideo(InputMessageVideo {
                video: tdlib::types::InputVideo {
                    video: file,
                    thumbnail: None,
                    cover: None,
                    start_timestamp: 0,
                    added_sticker_file_ids: vec![],
                    duration: info.duration,
                    width: info.width,
                    height: info.height,
                    supports_streaming: true,
                },
                caption,
                show_caption_above_media: false,
                self_destruct_type: None,
                has_spoiler: false,
            }),
            FileKind::Audio => InputMessageContent::InputMessageAudio(InputMessageAudio {
                audio: tdlib::types::InputAudio {
                    audio: file,
                    album_cover_thumbnail: None,
                    duration: info.duration,
                    title: info.title.clone(),
                    performer: info.performer.clone(),
                },
                caption,
            }),
            FileKind::Document => InputMessageContent::InputMessageDocument(InputMessageDocument {
                document: tdlib::types::InputDocument {
                    document: file,
                    thumbnail: None,
                    // Else a GIF becomes an animation, as in the other
                    // Telegram applications.
                    disable_content_type_detection: as_file
                        || in_album
                        || self.kind != FileKind::Document,
                },
                caption,
            }),
        }
    }
}

/// The requests that send the files: a message or an album each, the first
/// with the caption.
pub(crate) fn message_contents(
    files: &[SendFile],
    as_file: bool,
    caption: Option<tdlib::types::FormattedText>,
) -> Vec<Vec<tdlib::enums::InputMessageContent>> {
    let kinds: Vec<_> = files.iter().map(|file| file.kind_sent(as_file)).collect();
    let mut caption = caption;
    message_groups(&kinds)
        .into_iter()
        .map(|group| {
            let in_album = group.len() > 1;
            files[group]
                .iter()
                .map(|file| file.content(as_file, in_album, caption.take()))
                .collect()
        })
        .collect()
}

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/session/content/send_media_window.ui")]
    pub(crate) struct SendMediaWindow {
        pub(super) chat: glib::WeakRef<model::Chat>,
        pub(super) files: RefCell<Vec<SendFile>>,
        /// Whether a sending runs: a second one would send the files twice.
        pub(super) is_sending: Cell<bool>,
        pub(super) reply_to: OnceCell<i64>,
        /// The forum topic that the photo is sent to, if any.
        pub(super) topic: OnceCell<Option<tdlib::enums::MessageTopic>>,
        pub(super) emoji_chooser: RefCell<Option<gtk::EmojiChooser>>,
        #[template_child]
        pub(super) toast_overlay: TemplateChild<adw::ToastOverlay>,
        #[template_child]
        pub(super) content_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) picture: TemplateChild<gtk::Picture>,
        #[template_child]
        pub(super) file_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub(super) caption_entry: TemplateChild<ui::MessageEntry>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SendMediaWindow {
        const NAME: &'static str = "PaplSendMediaWindow";
        type Type = super::SendMediaWindow;
        type ParentType = adw::Window;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_callbacks();

            klass.install_action_async(
                "send-media-window.send-message",
                None,
                |widget, _, _| async move {
                    widget.send_message(false).await;
                },
            );
            klass.install_action_async(
                "send-media-window.send-as-file",
                None,
                |widget, _, _| async move {
                    widget.send_message(true).await;
                },
            );
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for SendMediaWindow {
        fn constructed(&self) {
            self.parent_constructed();

            let obj = self.obj();

            self.caption_entry.connect_activate(clone!(
                #[weak]
                obj,
                move |_| {
                    obj.activate_action("send-media-window.send-message", None)
                        .unwrap()
                }
            ));

            self.caption_entry.connect_emoji_button_press(clone!(
                #[weak]
                obj,
                move |_, button| {
                    obj.show_emoji_chooser(&button);
                }
            ));
        }

        fn dispose(&self) {
            if let Some(emoji_chooser) = self.emoji_chooser.take() {
                emoji_chooser.unparent();
            }
        }
    }

    impl WidgetImpl for SendMediaWindow {}
    impl WindowImpl for SendMediaWindow {}
    impl AdwWindowImpl for SendMediaWindow {}

    #[gtk::template_callbacks]
    impl SendMediaWindow {
        #[template_callback]
        fn on_key_pressed(
            &self,
            key: gdk::Key,
            _: u32,
            modifier: gdk::ModifierType,
            _: &gtk::EventControllerKey,
        ) -> glib::Propagation {
            if key == gdk::Key::Escape
                || (key == gdk::Key::w && modifier == gdk::ModifierType::CONTROL_MASK)
            {
                self.obj().close();
            }

            glib::Propagation::Proceed
        }
    }
}

glib::wrapper! {
    pub(crate) struct SendMediaWindow(ObjectSubclass<imp::SendMediaWindow>)
        @extends gtk::Widget, gtk::Window, adw::Window,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl SendMediaWindow {
    pub(crate) fn new(
        parent: &gtk::Window,
        chat: &model::Chat,
        topic: Option<tdlib::enums::MessageTopic>,
        paths: Vec<String>,
        reply_to: i64,
    ) -> Self {
        let obj: Self = glib::Object::builder()
            .property("transient-for", parent)
            .build();
        let imp = obj.imp();

        let files: Vec<_> = paths.into_iter().map(SendFile::new).collect();

        match files.as_slice() {
            [file] if file.kind == FileKind::Photo => {
                // The photo may be large, so it is decoded off the main thread.
                let picture = imp.picture.downgrade();
                let decoded_path = file.path.clone();
                glib::spawn_future_local(async move {
                    match ui::texture_loader::decode(&decoded_path).await {
                        Ok(texture) => {
                            if let Some(picture) = picture.upgrade() {
                                picture.set_paintable(Some(&texture));
                            }
                        }
                        Err(e) => log::warn!("Failed to load the photo to send: {e}"),
                    }
                });
                imp.content_stack.set_visible_child_name("picture");
            }
            files => {
                for file in files {
                    imp.file_list.append(&file_row(file));
                }
                imp.content_stack.set_visible_child_name("files");
            }
        }
        obj.set_title(Some(&window_title(&files)));
        // Sending as files is the same for files.
        obj.action_set_enabled(
            "send-media-window.send-as-file",
            files
                .iter()
                .any(|file| matches!(file.kind, FileKind::Photo | FileKind::Video)),
        );

        imp.caption_entry.set_chat(Some(chat.clone()));

        imp.chat.set(Some(chat));
        imp.files.replace(files);
        imp.reply_to.set(reply_to).unwrap();
        imp.topic.set(topic).unwrap();

        obj
    }

    fn show_emoji_chooser(&self, parent: &impl IsA<gtk::Widget>) {
        let imp = self.imp();
        let mut emoji_chooser = imp.emoji_chooser.borrow_mut();
        if emoji_chooser.is_none() {
            let chooser = gtk::EmojiChooser::new();
            chooser.set_parent(parent);
            chooser.connect_emoji_picked(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_, emoji| {
                    obj.imp().caption_entry.insert_at_cursor(emoji);
                }
            ));
            chooser.connect_hide(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_| {
                    obj.imp().caption_entry.grab_focus();
                }
            ));
            *emoji_chooser = Some(chooser);
        }
        emoji_chooser.as_ref().unwrap().popup();
    }

    /// Sends the file as a photo, or as a file, as the send buttons do.
    pub(crate) async fn send(&self, send_as_file: bool) {
        self.send_message(send_as_file).await;
    }

    async fn send_message(&self, send_as_file: bool) {
        use tdlib::enums::*;
        use tdlib::types::*;

        let imp = self.imp();
        if imp.is_sending.replace(true) {
            return;
        }

        let caption = imp.caption_entry.as_markdown().await;
        let mut files = imp.files.borrow().clone();
        for file in &mut files {
            file.probe(send_as_file).await;
        }

        let Some(chat) = imp.chat.upgrade() else {
            return;
        };
        let chat_id = chat.id();
        let client_id = chat.session_().client_().id();

        let reply_to_message_id = *imp.reply_to.get().unwrap();
        let reply_to = (reply_to_message_id != 0).then(|| {
            InputMessageReplyTo::Message(InputMessageReplyToMessage {
                message_id: reply_to_message_id,
                quote: None,
                checklist_task_id: 0,
                poll_option_id: String::new(),
            })
        });
        let topic = imp.topic.get().cloned().flatten();

        let mut error = None;
        for mut contents in message_contents(&files, send_as_file, caption) {
            let (topic, reply_to) = (topic.clone(), reply_to.clone());
            let result = if contents.len() == 1 {
                let content = contents.remove(0);
                tdlib::functions::send_message(chat_id, topic, reply_to, None, content, client_id)
                    .await
                    .map(|_| ())
            } else {
                tdlib::functions::send_message_album(
                    chat_id, topic, reply_to, None, contents, client_id,
                )
                .await
                .map(|_| ())
            };
            if let Err(e) = result {
                error = Some(e);
                break;
            }
        }

        match error {
            None => self.close(),
            Some(e) => {
                imp.is_sending.set(false);
                imp.toast_overlay.add_toast(
                    adw::Toast::builder()
                        .title(e.message)
                        .timeout(3)
                        .priority(adw::ToastPriority::High)
                        .build(),
                );
            }
        }
    }
}

/// The title of the window that sends the files.
fn window_title(files: &[SendFile]) -> String {
    match files {
        [file] => match file.kind {
            FileKind::Photo => gettext("Send Image"),
            FileKind::Video => gettext("Send Video"),
            FileKind::Audio => gettext("Send Audio"),
            FileKind::Document => gettext("Send File"),
        },
        files => {
            let n = u32::try_from(files.len()).unwrap_or(u32::MAX);
            ngettext_f(
                "Send {n} File",
                "Send {n} Files",
                n,
                &[("n", &n.to_string())],
            )
        }
    }
}

/// The row of a file in the list of the files to send: its icon, name and
/// size.
fn file_row(file: &SendFile) -> adw::ActionRow {
    let gfile = gio::File::for_path(&file.path);
    let name = gfile
        .basename()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(&name))
        .title_lines(1)
        .build();
    if let Ok(metadata) = std::fs::metadata(&file.path) {
        row.set_subtitle(&glib::format_size(metadata.len()));
    }

    let (content_type, _) = gio::content_type_guess(Some(&file.path), None::<&[u8]>);
    let image = gtk::Image::from_gicon(&gio::content_type_get_symbolic_icon(&content_type));
    row.add_prefix(&image);

    row
}

#[cfg(test)]
mod tests {
    use tdlib::enums::InputMessageContent as Content;

    use super::*;

    fn file(path: &str, kind: FileKind) -> SendFile {
        SendFile {
            path: path.to_owned(),
            kind,
            info: MediaInfo::default(),
        }
    }

    fn type_name(content: &Content) -> &'static str {
        match content {
            Content::InputMessagePhoto(_) => "photo",
            Content::InputMessageVideo(_) => "video",
            Content::InputMessageAudio(_) => "audio",
            Content::InputMessageDocument(_) => "document",
            _ => "other",
        }
    }

    #[test]
    fn files_are_sent_as_their_kind() {
        use FileKind::*;

        assert_eq!(FileKind::from_mime("image/png"), Photo);
        assert_eq!(FileKind::from_mime("image/jpeg"), Photo);
        assert_eq!(FileKind::from_mime("image/gif"), Document);
        assert_eq!(FileKind::from_mime("video/mp4"), Video);
        assert_eq!(FileKind::from_mime("video/x-matroska"), Document);
        assert_eq!(FileKind::from_mime("audio/mpeg"), Audio);
        assert_eq!(FileKind::from_mime("application/pdf"), Document);

        for (kind, as_file, expected) in [
            (Photo, false, "photo"),
            (Photo, true, "document"),
            (Video, false, "video"),
            (Video, true, "document"),
            (Audio, false, "audio"),
            (Audio, true, "audio"),
            (Document, false, "document"),
        ] {
            let content = file("/tmp/137", kind).content(as_file, false, None);
            assert_eq!(
                type_name(&content),
                expected,
                "{kind:?}, as file: {as_file}"
            );
        }

        // Only a lone file that is not sent as a file on purpose may become
        // something else at Telegram (a GIF: an animation).
        let detection_disabled = |kind, as_file, in_album| match file("/tmp/137", kind)
            .content(as_file, in_album, None)
        {
            Content::InputMessageDocument(message) => {
                message.document.disable_content_type_detection
            }
            content => panic!("not a document: {content:?}"),
        };
        assert!(!detection_disabled(Document, false, false));
        assert!(detection_disabled(Document, false, true));
        assert!(detection_disabled(Document, true, false));
        assert!(detection_disabled(Photo, true, false));
    }

    #[test]
    fn big_images_are_not_photos() {
        assert!(photo_size_fits(4000, 3000));
        assert!(photo_size_fits(0, 0), "an unknown size is left to TDLib");
        assert!(!photo_size_fits(8000, 4000));
        assert!(!photo_size_fits(2100, 100));
        assert!(!photo_size_fits(100, 2100));
        assert!(photo_size_fits(2000, 100));
    }

    #[test]
    fn files_are_grouped_into_albums() {
        use FileKind::*;

        assert!(message_groups(&[]).is_empty());
        assert_eq!(message_groups(&[Document]), [0..1]);
        assert_eq!(message_groups(&[Photo, Video, Photo]), [0..3]);
        assert_eq!(
            message_groups(&[Photo, Document, Document, Audio, Photo]),
            [0..1, 1..3, 3..4, 4..5]
        );
        assert_eq!(message_groups(&[Photo; 23]), [0..10, 10..20, 20..23]);
    }

    #[test]
    fn caption_goes_with_the_first_message() {
        use FileKind::*;

        let caption = tdlib::types::FormattedText {
            text: "137".to_owned(),
            entities: vec![],
        };
        let files = [
            file("/tmp/a.png", Photo),
            file("/tmp/b.mp4", Video),
            file("/tmp/c.pdf", Document),
        ];
        let caption_of = |content: &Content| match content {
            Content::InputMessagePhoto(message) => message.caption.clone(),
            Content::InputMessageVideo(message) => message.caption.clone(),
            Content::InputMessageDocument(message) => message.caption.clone(),
            _ => None,
        };

        let messages = message_contents(&files, false, Some(caption.clone()));
        let types: Vec<Vec<_>> = messages
            .iter()
            .map(|contents| contents.iter().map(type_name).collect())
            .collect();
        assert_eq!(types, [vec!["photo", "video"], vec!["document"]]);
        let captions: Vec<_> = messages.iter().flatten().map(caption_of).collect();
        assert_eq!(captions, [Some(caption.clone()), None, None]);

        // As files, the photo and the video join the album of the document.
        let messages = message_contents(&files, true, Some(caption));
        assert_eq!(messages.len(), 1);
        assert!(messages[0].iter().all(|c| type_name(c) == "document"));
    }
}
