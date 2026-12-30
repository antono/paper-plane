use std::cell::Cell;
use std::cell::RefCell;
use std::sync::OnceLock;

use gettextrs::gettext;
use glib::clone;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::CompositeTemplate;
use tdlib::enums::SpeechRecognitionResult;
use ui::MessageBaseExt;

use super::FileStatus;
use super::MediaDownloadButton;
use super::MediaLoader;
use crate::i18n::gettext_f;
use crate::model;
use crate::model::MediaType;
use crate::speech;
use crate::ui;
use crate::ui::session::playback_manager;
use crate::ui::session::player_stream::PlayerStream;
use crate::utils;

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/session/content/message_row/voice.ui")]
    pub(crate) struct MessageVoiceNote {
        pub(super) message: glib::WeakRef<model::Message>,
        /// The handlers of the message: its content and its transcript.
        pub(super) handler_ids: RefCell<Vec<glib::SignalHandlerId>>,
        /// The file of the voice note the loader is bound to.
        pub(super) voice_file_id: Cell<Option<i32>>,
        pub(super) loader_handler_id: RefCell<Option<glib::SignalHandlerId>>,
        /// The handlers of the shared media stream and of the playback
        /// manager that keep the play button and the waveform progress in
        /// sync with the playback. Connected while the row is mapped.
        pub(super) stream_handler_ids: RefCell<Vec<glib::SignalHandlerId>>,
        pub(super) changed_handler_id: Cell<Option<playback_manager::ChangedHandlerId>>,
        /// Whether the playback should start once the download of the voice
        /// note finishes.
        pub(super) play_when_downloaded: Cell<bool>,
        /// The shared playback engine the row follows while it is mapped.
        pub(super) playback: RefCell<Option<playback_manager::PlaybackManager>>,
        /// The playback engine of a test, which has no session view.
        #[cfg(test)]
        pub(super) test_playback: RefCell<Option<playback_manager::PlaybackManager>>,
        pub(super) loader: MediaLoader,
        #[template_child]
        pub(super) message_bubble: TemplateChild<ui::MessageBubble>,
        #[template_child]
        pub(super) waveform: TemplateChild<ui::Waveform>,
        #[template_child]
        pub(super) duration_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) play_image: TemplateChild<gtk::Image>,
        #[template_child]
        pub(super) download_button: TemplateChild<MediaDownloadButton>,
        #[template_child]
        pub(super) transcribe_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) transcribe_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) transcribe_image: TemplateChild<gtk::Image>,
        #[template_child]
        pub(super) click: TemplateChild<gtk::GestureClick>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MessageVoiceNote {
        const NAME: &'static str = "PaplMessageVoiceNote";
        type Type = super::MessageVoiceNote;
        type ParentType = ui::MessageBase;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);

            klass.set_css_name("messagevoice");
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for MessageVoiceNote {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                vec![glib::ParamSpecObject::builder::<model::Message>("message")
                    .explicit_notify()
                    .build()]
            })
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
                "message" => self.obj().set_message(value.get().unwrap()),
                _ => unimplemented!(),
            }
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "message" => self.message.upgrade().to_value(),
                _ => unimplemented!(),
            }
        }

        fn constructed(&self) {
            self.parent_constructed();

            let obj = self.obj();

            let handler_id = self.loader.connect_status_notify(clone!(
                #[weak]
                obj,
                move |_| {
                    obj.update_status_ui();
                }
            ));
            *self.loader_handler_id.borrow_mut() = Some(handler_id);

            self.click.connect_released(clone!(
                #[weak]
                obj,
                move |_, _, _, _| {
                    obj.handle_click();
                }
            ));

            self.transcribe_button.connect_clicked(clone!(
                #[weak]
                obj,
                move |_| obj.toggle_transcript()
            ));

            obj.connect_map(|obj| obj.connect_playback());
            obj.connect_unmap(|obj| obj.disconnect_playback());
        }

        fn dispose(&self) {
            let obj = self.obj();

            if let Some(handler_id) = self.loader_handler_id.borrow_mut().take() {
                self.loader.disconnect(handler_id);
            }

            obj.disconnect_playback();
        }
    }

    impl WidgetImpl for MessageVoiceNote {}
    impl ui::MessageBaseImpl for MessageVoiceNote {}
}

glib::wrapper! {
    pub(crate) struct MessageVoiceNote(ObjectSubclass<imp::MessageVoiceNote>)
        @extends gtk::Widget, ui::MessageBase,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl MessageBaseExt for MessageVoiceNote {
    type Message = model::Message;

    fn set_message(&self, message: &Self::Message) {
        let imp = self.imp();

        let old_message = imp.message.upgrade();
        if old_message.as_ref() == Some(message) {
            return;
        }

        if let Some(old_message) = old_message {
            for handler_id in imp.handler_ids.take() {
                old_message.disconnect(handler_id);
            }
        }

        imp.message_bubble.update_from_message(message, true);
        // Update the message.
        let mut handler_ids = vec![message.connect_content_notify(clone!(
            #[weak(rename_to = obj)]
            self,
            move |message| {
                obj.update_row(message);
            }
        ))];
        handler_ids.extend(
            [
                "can-recognize-speech",
                "is-recognizing-speech",
                "is-transcript-hidden",
                "local-transcript",
            ]
            .map(|property| {
                message.connect_notify_local(
                    Some(property),
                    clone!(
                        #[weak(rename_to = obj)]
                        self,
                        move |message, _| obj.update_transcript(message)
                    ),
                )
            }),
        );
        imp.handler_ids.replace(handler_ids);
        imp.voice_file_id.set(None);
        self.update_row(message);
        // Whether the voice note can be transcribed. TDLib knows it without
        // asking the server.
        message.fetch_properties();

        imp.message.set(Some(message));
        self.sync_playback_ui();
        self.notify("message");
    }
}

impl MessageVoiceNote {
    /// The shared playback engine of the session, if it is still alive.
    fn playback_manager(&self) -> Option<playback_manager::PlaybackManager> {
        #[cfg(test)]
        if let Some(manager) = self.imp().test_playback.borrow().clone() {
            return Some(manager);
        }
        self.ancestor(ui::Session::static_type())
            .and_downcast::<ui::Session>()
            .map(|session| session.playback_manager().clone())
    }

    /// The path of the voice note, if it has been downloaded.
    fn media_path(&self) -> Option<glib::GString> {
        if self.imp().loader.status() != FileStatus::Downloaded {
            return None;
        }

        self.imp().loader.path()
    }

    fn update_row(&self, message: &model::Message) {
        match message.content().0 {
            tdlib::enums::MessageContent::MessageVoiceNote(td_message) => {
                let imp = self.imp();

                let voice_note = td_message.voice_note;

                imp.waveform.set_waveform(&voice_note.waveform);
                imp.duration_label
                    .set_text(&format_duration(voice_note.duration));
                self.update_transcript(message);

                // The content changes with the transcript too: that must not
                // end a download or the wish to play the voice note after it.
                if imp.voice_file_id.replace(Some(voice_note.voice.id)) == Some(voice_note.voice.id)
                {
                    return;
                }

                imp.play_when_downloaded.set(false);
                imp.loader.bind(
                    &message.chat_().session_(),
                    MediaType::File,
                    &voice_note.voice,
                );
                imp.loader.maybe_start_auto_download();

                self.update_status_ui();
            }
            _ => unreachable!(),
        }
    }

    /// Shows the caption and, below it, the transcript of the voice note, and
    /// what the button of the transcript does.
    fn update_transcript(&self, message: &model::Message) {
        let imp = self.imp();
        let tdlib::enums::MessageContent::MessageVoiceNote(content) = message.content().0 else {
            return;
        };
        let transcript = Transcript::of(message);

        let is_busy = message.is_recognizing_speech() || transcript.is_pending;
        let is_shown = transcript.text.is_some() && !message.is_transcript_hidden();

        let mut label = utils::parse_formatted_text(content.caption);
        for class in ["caption", "dim-label"] {
            if is_shown {
                imp.message_bubble.remove_message_label_class(class);
            } else {
                imp.message_bubble.add_message_label_class(class);
            }
        }
        if let Some(text) = transcript.text.as_ref().filter(|_| is_shown) {
            if !label.is_empty() {
                label.push('\n');
            }
            label.push_str(&glib::markup_escape_text(text));
        }
        imp.message_bubble.set_label(label);

        imp.transcribe_button.set_visible(
            speech::IS_AVAILABLE || transcript.text.is_some() || message.can_recognize_speech(),
        );
        imp.transcribe_button.set_sensitive(!is_busy);
        imp.transcribe_stack
            .set_visible_child_name(if is_busy { "spinner" } else { "icon" });
        imp.transcribe_image.set_icon_name(Some(if is_shown {
            "pan-up-symbolic"
        } else {
            "transcribe-symbolic"
        }));
        let tooltip = if is_shown {
            gettext("Hide Transcript")
        } else {
            gettext("Show Transcript")
        };
        imp.transcribe_button.set_tooltip_text(Some(&tooltip));
        imp.transcribe_button
            .update_property(&[gtk::accessible::Property::Label(&tooltip)]);
    }

    /// Shows or hides the transcript, which is made first: on this computer
    /// if there is a speech model, else by Telegram if it does that for the
    /// user. The user is offered the model if neither can.
    fn toggle_transcript(&self) {
        let Some(message) = self.imp().message.upgrade() else {
            return;
        };
        if Transcript::of(&message).text.is_some() {
            message.set_is_transcript_hidden(!message.is_transcript_hidden());
            return;
        }

        message.set_is_transcript_hidden(false);
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let result = if !speech::is_ready() && message.can_recognize_speech() {
                    message.recognize_speech().await.map_err(|e| e.message)
                } else if speech::dialog::ensure_model(&obj).await {
                    message.recognize_speech_locally().await
                } else {
                    return;
                };
                let Err(e) = result else {
                    return;
                };
                log::warn!("Failed to transcribe a voice note: {e}");
                // The row may be gone by now.
                if obj.ancestor(adw::ToastOverlay::static_type()).is_some() {
                    utils::show_toast(&obj, transcript_error(&e));
                }
            }
        ));
    }

    /// What the transcript button offers (`none`, `show`, `hide` or `busy`)
    /// and the text below the voice note, for the automation.
    pub(crate) fn automation_state(&self) -> String {
        let imp = self.imp();
        let button = if !imp.transcribe_button.get_visible() {
            "none"
        } else if !imp.transcribe_button.is_sensitive() {
            "busy"
        } else if imp.transcribe_image.icon_name().as_deref() == Some("pan-up-symbolic") {
            "hide"
        } else {
            "show"
        };
        format!(
            "{button}\t{}",
            imp.message_bubble.label_text().replace('\n', " / ")
        )
    }

    /// Clicks the transcript button, as the user does.
    pub(crate) fn click_transcribe(&self) {
        self.imp().transcribe_button.emit_clicked();
    }

    /// Updates the widgets according to the status of the loader.
    fn update_status_ui(&self) {
        let imp = self.imp();
        let status = imp.loader.status();

        match status {
            FileStatus::Downloaded => {
                imp.download_button.set_visible(false);
                self.sync_playback_ui();

                if imp.play_when_downloaded.take() {
                    self.toggle_playback();
                }
            }
            // Uploads are driven by the sender side, so there is nothing to
            // react to.
            FileStatus::Uploading(_) => imp.download_button.set_visible(false),
            _ => {
                imp.download_button.set_visible(true);
                imp.download_button.set_status(status);
            }
        }
    }

    fn handle_click(&self) {
        let imp = self.imp();

        match imp.loader.status() {
            // Clicking again cancels the download.
            FileStatus::Downloading(_) => imp.loader.cancel_download(),
            // Download the voice note and start playing it as soon as it is
            // done.
            FileStatus::CanBeDownloaded => {
                imp.play_when_downloaded.set(true);
                imp.loader.request_download();
            }
            // Uploads are driven by the sender side, so there is nothing to
            // react to.
            FileStatus::Uploading(_) => {}
            FileStatus::Downloaded => self.toggle_playback(),
        }
    }

    /// Plays or pauses the voice note on the shared media stream of the
    /// session.
    fn toggle_playback(&self) {
        let Some(manager) = self.playback_manager() else {
            return;
        };
        let Some(path) = self.media_path() else {
            return;
        };
        let Some(message) = self.imp().message.upgrade() else {
            return;
        };

        if manager.is_current(&path) {
            manager.toggle_pause();
            return;
        }

        manager.play_file(
            &path,
            || {},
            |media: &PlayerStream| {
                // Set on the prepared stream, see MediaViewerPage
                media.set_muted(false);
                media.set_loop(false);
                media.play();
            },
            || {},
        );
        manager.set_audio_message(&message);
    }

    /// Connects the handlers that keep the play button and the waveform
    /// progress in sync with the shared playback.
    ///
    /// Every mapped voice note row follows the playback, so that a row shows
    /// the playback of its voice note also when it was recycled or created
    /// after the playback started.
    fn connect_playback(&self) {
        self.disconnect_playback();

        let Some(manager) = self.playback_manager() else {
            return;
        };
        let imp = self.imp();
        let media = manager.stream();

        let ids = ["playing", "timestamp", "duration", "prepared", "ended"]
            .into_iter()
            .map(|property| {
                media.connect_notify_local(
                    Some(property),
                    clone!(
                        #[weak(rename_to = obj)]
                        self,
                        move |_: &PlayerStream, _| obj.sync_playback_ui(),
                    ),
                )
            })
            .collect();
        *imp.stream_handler_ids.borrow_mut() = ids;

        imp.changed_handler_id
            .set(Some(manager.connect_changed(clone!(
                #[weak(rename_to = obj)]
                self,
                move || obj.sync_playback_ui()
            ))));
        *imp.playback.borrow_mut() = Some(manager);

        self.sync_playback_ui();
    }

    /// Disconnects the handlers of `connect_playback`.
    fn disconnect_playback(&self) {
        let imp = self.imp();

        let Some(manager) = imp.playback.take() else {
            return;
        };
        let media = manager.stream();
        for id in imp.stream_handler_ids.take() {
            media.disconnect(id);
        }
        if let Some(id) = imp.changed_handler_id.take() {
            manager.disconnect_changed(id);
        }
    }

    /// Whether `manager` plays the voice note of the row.
    ///
    /// The voice note is recognized by its message, since the row of a
    /// voice note that is played may not know the downloaded file yet (a
    /// recycled one, for example).
    fn is_played_by(&self, manager: &playback_manager::PlaybackManager) -> bool {
        let Some(message) = self.imp().message.upgrade() else {
            return false;
        };
        match manager.audio_message() {
            Some(played) => {
                played == message
                    || (played.id() == message.id() && played.chat_().id() == message.chat_().id())
            }
            None => self
                .media_path()
                .is_some_and(|path| manager.is_current(&path)),
        }
    }

    /// Shows whether the voice note is played and how far.
    fn sync_playback_ui(&self) {
        let imp = self.imp();

        let current = imp
            .playback
            .borrow()
            .clone()
            .or_else(|| self.playback_manager())
            .filter(|manager| self.is_played_by(manager))
            .map(|manager| manager.stream());

        let (playing, progress) = match current {
            Some(media) => {
                // The stream is paused until it is prepared, so a pending
                // playback is shown as a playing one.
                let pending = !media.is_prepared() && media.error().is_none();
                let duration = media.duration();
                let progress = if duration > 0 && !media.is_ended() {
                    media.timestamp() as f64 / duration as f64
                } else {
                    0.0
                };
                (media.is_playing() || pending, progress)
            }
            None => (false, 0.0),
        };

        imp.play_image.set_icon_name(Some(if playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        }));
        imp.waveform.set_progress(progress);
    }
}

/// The transcript of a voice note, as far as it is there.
#[derive(Debug, Default, PartialEq, Eq)]
struct Transcript {
    text: Option<String>,
    is_pending: bool,
}

impl Transcript {
    /// The transcript of Telegram, or else the one made on this computer.
    fn of(message: &model::Message) -> Self {
        let transcript = Self::new(message.speech_recognition_result().as_ref());
        match message.local_transcript() {
            Some(text) if transcript.text.is_none() => Self {
                text: Some(shown_text(&text)),
                is_pending: false,
            },
            _ => transcript,
        }
    }

    fn new(result: Option<&SpeechRecognitionResult>) -> Self {
        match result {
            Some(SpeechRecognitionResult::Text(result)) => Self {
                text: Some(shown_text(&result.text)),
                is_pending: false,
            },
            Some(SpeechRecognitionResult::Pending(result)) => Self {
                text: Some(&result.partial_text)
                    .filter(|text| !text.is_empty())
                    .map(|text| format!("{text}…")),
                is_pending: true,
            },
            // After an error Telegram can be asked again.
            Some(SpeechRecognitionResult::Error(_)) | None => Self::default(),
        }
    }
}

/// The recognized `text`, or that there is none.
fn shown_text(text: &str) -> String {
    if text.trim().is_empty() {
        gettext("No speech was recognized")
    } else {
        text.to_owned()
    }
}

/// Why there is no transcript, for the user.
fn transcript_error(error: &str) -> String {
    if error == "MSG_VOICE_TOO_LONG" {
        gettext("The voice message is too long to be transcribed")
    } else {
        gettext_f(
            "Failed to transcribe the voice message: {error}",
            &[("error", error)],
        )
    }
}

fn format_duration(seconds: i32) -> String {
    let minutes = seconds / 60;
    let seconds = seconds % 60;

    format!("{minutes:02}:{seconds:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_minutes_and_seconds() {
        assert_eq!(format_duration(0), "00:00");
        assert_eq!(format_duration(7), "00:07");
        assert_eq!(format_duration(137), "02:17");
        assert_eq!(format_duration(3600), "60:00");
    }

    #[test]
    fn transcripts_are_partial_until_they_are_done() {
        use tdlib::types;

        let new = |result| {
            let transcript = Transcript::new(Some(&result));
            (transcript.text, transcript.is_pending)
        };
        let pending = |text: &str| {
            SpeechRecognitionResult::Pending(types::SpeechRecognitionResultPending {
                partial_text: text.to_owned(),
            })
        };
        let done = |text: &str| {
            SpeechRecognitionResult::Text(types::SpeechRecognitionResultText {
                text: text.to_owned(),
            })
        };
        assert_eq!(Transcript::new(None), Transcript::default());
        assert_eq!(new(pending("")), (None, true));
        assert_eq!(new(pending("Call")), (Some("Call…".to_owned()), true));
        assert_eq!(new(done("Call 137")), (Some("Call 137".to_owned()), false));
        assert!(new(done(" ")).0.is_some_and(|text| !text.trim().is_empty()));
        // Telegram can be asked again.
        let error = SpeechRecognitionResult::Error(types::SpeechRecognitionResultError {
            error: types::Error {
                code: 400,
                message: "MSG_VOICE_TOO_LONG".to_owned(),
            },
        });
        assert_eq!(new(error), (None, false));
    }
}

/// Checks of the voice note row that need GTK, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_check() {
    use crate::model::test_support::*;

    eprintln!("voice notes play from their row");

    isolated(|| {
        let session = session();
        let chat = add_chat(&session, ME);
        let wav = playback_manager::tests::silent_wav("voice-note");
        // Larger than what is downloaded automatically
        let mut voice = file(600);
        voice.size = 1 << 30;
        voice.expected_size = 1 << 30;
        let content =
            tdlib::enums::MessageContent::MessageVoiceNote(tdlib::types::MessageVoiceNote {
                voice_note: tdlib::types::VoiceNote {
                    duration: 1,
                    waveform: String::new(),
                    mime_type: "audio/wav".to_owned(),
                    speech_recognition_result: None,
                    voice: voice.clone(),
                },
                caption: formatted_text(""),
                is_listened: false,
            });
        let message = model::Message::new(&chat, message(ME, 1, DAY, 0, content));

        let row: MessageVoiceNote = glib::Object::new();
        let manager = playback_manager::PlaybackManager::new();
        row.imp().test_playback.replace(Some(manager.clone()));
        row.set_message(&message);
        let imp = row.imp();

        // The row follows the playback while it is shown.
        let window = gtk::Window::new();
        window.set_child(Some(&row));
        window.present();
        let context = glib::MainContext::ref_thread_default();
        while !row.is_mapped() {
            context.iteration(true);
        }
        let icon = || imp.play_image.icon_name().unwrap_or_default();

        // Not downloaded: a click downloads the voice note (f966e155)...
        assert!(imp.download_button.is_visible());
        row.handle_click();
        assert!(imp.play_when_downloaded.get());
        assert!(matches!(imp.loader.status(), FileStatus::Downloading(_)));

        // A transcript that arrives in between does not end the download.
        assert_eq!(row.automation_state(), "show\t");
        // The one made on this computer shows until Telegram has one.
        message.set_local_transcript(Some("2 < 137"));
        assert_eq!(row.automation_state(), "hide\t2 &lt; 137");
        assert!(imp.play_when_downloaded.get());
        message.set_local_transcript(Some(" "));
        assert!(row.automation_state().len() > "hide\t ".len());
        let mut content = message.content().0;
        if let tdlib::enums::MessageContent::MessageVoiceNote(data) = &mut content {
            data.voice_note.speech_recognition_result = Some(SpeechRecognitionResult::Text(
                tdlib::types::SpeechRecognitionResultText {
                    text: "1 < 137".to_owned(),
                },
            ));
        }
        message.handle_update(tdlib::enums::Update::MessageContent(
            tdlib::types::UpdateMessageContent {
                chat_id: ME,
                message_id: 1,
                new_content: content,
            },
        ));
        assert_eq!(row.automation_state(), "hide\t1 &lt; 137");
        assert!(imp.play_when_downloaded.get());
        assert!(matches!(imp.loader.status(), FileStatus::Downloading(_)));
        row.click_transcribe();
        assert_eq!(row.automation_state(), "show\t");
        row.click_transcribe();
        assert_eq!(row.automation_state(), "hide\t1 &lt; 137");

        // ...and plays it as soon as the download is done.
        let mut downloaded = voice;
        downloaded.local.path = wav.to_str().unwrap().to_owned();
        downloaded.local.is_downloading_completed = true;
        downloaded.local.downloaded_size = downloaded.size;
        session.handle_update(tdlib::enums::Update::File(tdlib::types::UpdateFile {
            file: downloaded,
        }));
        while context.iteration(false) {}

        assert_eq!(imp.loader.status(), FileStatus::Downloaded);
        assert!(!imp.download_button.is_visible());
        assert!(!imp.play_when_downloaded.get());
        assert!(
            manager.is_current(wav.to_str().unwrap()),
            "the voice note is not played"
        );
        assert_eq!(manager.audio_message().as_ref(), Some(&message));
        assert_eq!(icon(), "media-playback-pause-symbolic");

        // Once prepared it plays; a second click pauses it.
        let media = manager.stream();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !media.is_playing() && std::time::Instant::now() < deadline {
            context.iteration(false);
        }
        assert!(
            media.is_playing(),
            "the voice note did not start: {:?}",
            media.error()
        );
        assert_eq!(icon(), "media-playback-pause-symbolic");
        row.handle_click();
        assert!(!media.is_playing());
        assert_eq!(icon(), "media-playback-start-symbolic");
        if media.timestamp() > 0 {
            assert!(imp.waveform.progress() > 0.0, "the progress is not shown");
        }

        // Another row of the same voice note (a recycled one, for example)
        // shows the playback as well.
        let other: MessageVoiceNote = glib::Object::new();
        other.imp().test_playback.replace(Some(manager.clone()));
        other.set_message(&message);
        window.set_child(Some(&other));
        while !other.is_mapped() {
            context.iteration(true);
        }
        assert_eq!(
            other.imp().play_image.icon_name().unwrap_or_default(),
            "media-playback-start-symbolic"
        );
        manager.toggle_pause();
        // The short file may have ended already, which stops the playback.
        let expected = if media.is_playing() {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        };
        assert_eq!(
            other.imp().play_image.icon_name().unwrap_or_default(),
            expected
        );

        manager.stop();
        assert!(manager.audio_message().is_none());
        assert_eq!(
            other.imp().play_image.icon_name().unwrap_or_default(),
            "media-playback-start-symbolic"
        );
        window.destroy();
    });
}
