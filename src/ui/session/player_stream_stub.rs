//! The media stream of a build without the player (no `player` feature, as
//! on Android, where GStreamer and its GTK sink are not available yet): every
//! source fails to load, so that the media widgets show an error instead of
//! a video or a voice note.

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

/// The error of every playback, and of every frame of a video.
fn unavailable() -> String {
    "Playback is not available in this build".to_owned()
}

/// The first frame of the video at `path`: never available without the
/// player.
pub(crate) fn decode_video_frame(_path: &str) -> Result<gdk::MemoryTexture, String> {
    Err(unavailable())
}

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub(crate) struct PlayerStream;

    #[glib::object_subclass]
    impl ObjectSubclass for PlayerStream {
        const NAME: &'static str = "PaplPlayerStream";
        type Type = super::PlayerStream;
        type ParentType = gtk::MediaStream;
        type Interfaces = (gdk::Paintable,);
    }

    impl ObjectImpl for PlayerStream {}

    impl PaintableImpl for PlayerStream {
        fn snapshot(&self, _snapshot: &gdk::Snapshot, _width: f64, _height: f64) {}
    }

    impl MediaStreamImpl for PlayerStream {
        fn play(&self) -> bool {
            false
        }
    }
}

glib::wrapper! {
    /// A media stream that never plays. See the module docs.
    pub(crate) struct PlayerStream(ObjectSubclass<imp::PlayerStream>)
        @extends gtk::MediaStream,
        @implements gdk::Paintable;
}

impl Default for PlayerStream {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl PlayerStream {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Fails right away: there is no pipeline to load `path` into.
    pub(crate) fn load(&self, _path: &str) {
        if self.is_prepared() {
            self.stream_unprepared();
        }
        self.set_error(glib::Error::new(
            gtk::gio::IOErrorEnum::NotSupported,
            &unavailable(),
        ));
    }

    pub(crate) fn unload(&self) {
        if self.is_prepared() {
            self.stream_unprepared();
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    pub(crate) fn check() {}
}
