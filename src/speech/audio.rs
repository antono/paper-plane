//! Audio as tinyasr wants it, from a file or from the microphone: chunks of
//! mono samples at 16 kHz.

use gst::prelude::*;
use gtk::glib;

use super::Error;

/// How long to wait for the next samples of a file. Decoding is much faster
/// than this.
const FILE_TIMEOUT: gst::ClockTime = gst::ClockTime::from_seconds(10);
/// How long a call of [`Source::read`] waits for the microphone, so that the
/// caller notices in between that it should stop.
const MICROPHONE_TIMEOUT: gst::ClockTime = gst::ClockTime::from_mseconds(100);

/// What [`Source::read`] gives.
pub(super) enum Chunk {
    Samples(Vec<f32>),
    /// The microphone gave nothing yet.
    Nothing,
    End,
}

/// A running pipeline that gives samples. It stops when it is dropped.
pub(super) struct Source {
    pipeline: gst::Pipeline,
    sink: gst::Element,
    timeout: gst::ClockTime,
    is_live: bool,
}

impl Source {
    /// The audio of the file `path`.
    pub(super) fn file(path: &str) -> Result<Self, Error> {
        init()?;
        let source = element("filesrc")?;
        source.set_property("location", path);
        let decoder = element("decodebin")?;
        Self::new(&[source, decoder], FILE_TIMEOUT, false)
    }

    /// What the default microphone hears.
    pub(super) fn microphone() -> Result<Self, Error> {
        init()?;
        Self::new(&[element("autoaudiosrc")?], MICROPHONE_TIMEOUT, true)
    }

    /// Runs `head`, whose last element may add its pad later, into a sink
    /// that gives samples.
    fn new(head: &[gst::Element], timeout: gst::ClockTime, is_live: bool) -> Result<Self, Error> {
        let fail = |e: glib::BoolError| Error::Audio(e.to_string());

        let convert = element("audioconvert")?;
        let resample = element("audioresample")?;
        let sink = element("appsink")?;
        sink.set_property(
            "caps",
            gst::Caps::builder("audio/x-raw")
                .field(
                    "format",
                    if cfg!(target_endian = "big") {
                        "F32BE"
                    } else {
                        "F32LE"
                    },
                )
                .field("rate", tinyasr::SAMPLE_RATE as i32)
                .field("channels", 1i32)
                .field("layout", "interleaved")
                .build(),
        );
        sink.set_property("sync", false);
        // The microphone must not fill the memory if the recognizer is slow,
        // but no word may get lost either: this is about ten minutes. A file
        // waits.
        sink.set_property("max-buffers", if is_live { 60_000u32 } else { 64 });

        let pipeline = gst::Pipeline::new();
        pipeline
            .add_many(head.iter().chain([&convert, &resample, &sink]))
            .map_err(fail)?;
        gst::Element::link_many(head).map_err(fail)?;
        gst::Element::link_many([&convert, &resample, &sink]).map_err(fail)?;
        if let Some(last) = head.last() {
            if last.static_pad("src").is_some() {
                last.link(&convert).map_err(fail)?;
            } else {
                let target = convert.downgrade();
                last.connect_pad_added(move |_, pad| {
                    let Some(pad_target) = target
                        .upgrade()
                        .and_then(|convert| convert.static_pad("sink"))
                    else {
                        return;
                    };
                    let is_audio = pad
                        .current_caps()
                        .and_then(|caps| caps.structure(0).map(|s| s.name().starts_with("audio/")))
                        .unwrap_or_default();
                    if is_audio && !pad_target.is_linked() {
                        if let Err(e) = pad.link(&pad_target) {
                            log::warn!("Failed to link the audio of a file: {e}");
                        }
                    }
                });
            }
        }

        let source = Self {
            pipeline,
            sink,
            timeout,
            is_live,
        };
        if source.pipeline.set_state(gst::State::Playing).is_err() {
            return Err(source
                .error()
                .unwrap_or_else(|| Error::Audio("the audio does not start".to_owned())));
        }
        Ok(source)
    }

    /// Ends the audio after what was heard so far.
    pub(super) fn finish(&self) {
        self.pipeline.send_event(gst::event::Eos::new());
    }

    /// The next samples.
    pub(super) fn read(&self) -> Result<Chunk, Error> {
        let sample = self
            .sink
            .emit_by_name::<Option<gst::Sample>>("try-pull-sample", &[&self.timeout.nseconds()]);
        let Some(sample) = sample else {
            if let Some(error) = self.error() {
                return Err(error);
            }
            if self.sink.property::<bool>("eos") {
                return Ok(Chunk::End);
            }
            return if self.is_live {
                Ok(Chunk::Nothing)
            } else {
                Err(Error::Audio("there is no audio in the file".to_owned()))
            };
        };
        let buffer = sample
            .buffer()
            .ok_or_else(|| Error::Audio("a sample without a buffer".to_owned()))?;
        let map = buffer
            .map_readable()
            .map_err(|e| Error::Audio(e.to_string()))?;
        Ok(Chunk::Samples(
            map.as_chunks()
                .0
                .iter()
                .map(|bytes| f32::from_ne_bytes(*bytes))
                .collect(),
        ))
    }

    /// The error that stopped the pipeline, if there is one.
    fn error(&self) -> Option<Error> {
        let message = self
            .pipeline
            .bus()?
            .pop_filtered(&[gst::MessageType::Error])?;
        match message.view() {
            gst::MessageView::Error(error) => Some(Error::Audio(error.error().to_string())),
            _ => None,
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn init() -> Result<(), Error> {
    gst::init().map_err(|e| Error::Audio(e.to_string()))
}

fn element(name: &str) -> Result<gst::Element, Error> {
    gst::ElementFactory::make(name)
        .build()
        .map_err(|e| Error::Audio(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_resampled_to_16_khz_mono() {
        // A second of a square wave, 44.1 kHz stereo.
        let rate = 44_100u32;
        let mut wav = Vec::new();
        let data_size = rate * 4;
        wav.extend(b"RIFF");
        wav.extend((36 + data_size).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 4).to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_size.to_le_bytes());
        for i in 0..rate {
            let value: i16 = if i / 50 % 2 == 0 { 16_384 } else { -16_384 };
            wav.extend(value.to_le_bytes());
            wav.extend(value.to_le_bytes());
        }
        let dir = temp_dir::TempDir::new().unwrap();
        let path = dir.path().join("square.wav");
        std::fs::write(&path, wav).unwrap();

        let source = Source::file(path.to_str().unwrap()).unwrap();
        let mut samples = Vec::new();
        while let Chunk::Samples(chunk) = source.read().unwrap() {
            samples.extend(chunk);
        }
        assert!(samples.len().abs_diff(16_000) < 200, "{}", samples.len());
        let loud = samples.iter().filter(|s| (0.3..0.8).contains(&s.abs()));
        assert!(loud.count() > 12_000);
    }

    #[test]
    fn a_file_without_audio_is_an_error() {
        let dir = temp_dir::TempDir::new().unwrap();
        let path = dir.path().join("text.ogg");
        std::fs::write(&path, "not audio at all, 137 times").unwrap();
        let read = Source::file(path.to_str().unwrap()).and_then(|source| source.read());
        assert!(matches!(read, Err(Error::Audio(_))));
        let read = Source::file("/nonexistent/137.ogg").and_then(|source| source.read());
        assert!(matches!(read, Err(Error::Audio(_))));
    }
}
