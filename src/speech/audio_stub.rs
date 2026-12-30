//! The audio of a build without the `speech` feature, as on Android, where
//! GStreamer is not available yet: there is none.
#![allow(dead_code)]

use super::Error;

/// What [`Source::read`] gives.
pub(super) enum Chunk {
    Samples(Vec<f32>),
    Nothing,
    End,
}

/// A source of samples, which cannot be made.
pub(super) struct Source;

impl Source {
    pub(super) fn file(_path: &str) -> Result<Self, Error> {
        Err(unavailable())
    }

    pub(super) fn microphone() -> Result<Self, Error> {
        Err(unavailable())
    }

    pub(super) fn finish(&self) {}

    pub(super) fn read(&self) -> Result<Chunk, Error> {
        Ok(Chunk::End)
    }
}

fn unavailable() -> Error {
    Error::Audio("speech recognition is not available in this build".to_owned())
}
