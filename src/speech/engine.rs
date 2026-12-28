//! Runs the recognizer on threads of its own.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;
use std::time::Instant;

use gtk::gio;
use gtk::glib;

use super::audio::Chunk;
use super::audio::Source;
use super::catalog;
use super::Error;
use super::Store;

/// How much audio the language of a recording is recognized from; the
/// detector hears no more.
const DETECTION_SAMPLES: usize = 30 * tinyasr::SAMPLE_RATE as usize;
/// How much speech the language of a dictation is recognized from: the text
/// shows up only after it.
const DICTATION_DETECTION_SAMPLES: usize = 2 * tinyasr::SAMPLE_RATE as usize;
/// A language heard with this probability is not a guess.
const SURE: f32 = 0.5;
/// How much new audio there must be to look for speech again.
const DETECTION_STEP: usize = tinyasr::SAMPLE_RATE as usize / 2;
/// How long the models stay in the memory after they were used.
const KEEP_LOADED: Duration = Duration::from_secs(300);
/// How long the microphone may take to give the first sound. A sound server
/// without one may accept the request and stay silent.
const MICROPHONE_START: Duration = Duration::from_secs(10);
/// More threads do not make it faster.
const MAX_THREADS: usize = 4;

/// The loaded models. They take about 50 MB of memory.
struct Engine {
    /// The recognizer they were loaded from.
    path: PathBuf,
    models: tinyasr::Models,
    detector: tinyasr::lid::Model,
}

/// The models that were used last, and when.
static LOADED: Mutex<Option<(Arc<Engine>, Instant)>> = Mutex::new(None);

impl Engine {
    /// The models in `files`, which are in the memory already if they were
    /// used a short time ago.
    fn get(files: &ModelPaths) -> Result<Arc<Self>, Error> {
        // Held while loading, so that two callers do not load them twice.
        let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((engine, used)) = loaded.as_mut() {
            if engine.path == files.recognizer {
                *used = Instant::now();
                return Ok(engine.clone());
            }
        }
        *loaded = None;

        let fail = |e: &str| Error::Model(e.to_owned());
        let read = |path: &PathBuf| {
            std::fs::read(path).map_err(|e| Error::Model(format!("{}: {e}", path.display())))
        };
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get() / 2)
            .clamp(1, MAX_THREADS);

        let mut models = tinyasr::Models::load_file(&files.recognizer, &files.vad).map_err(fail)?;
        models
            .set_para(Some(&read(&files.paragraphs)?))
            .map_err(fail)?;
        models.set_threads(threads);
        let mut detector =
            tinyasr::lid::Model::from_bytes(&read(&files.detector)?).map_err(fail)?;
        detector.set_vad(&read(&files.vad)?).map_err(fail)?;
        detector.set_threads(threads);

        let engine = Arc::new(Self {
            path: files.recognizer.clone(),
            models,
            detector,
        });
        *loaded = Some((engine.clone(), Instant::now()));
        Ok(engine)
    }

    /// The language spoken in `samples`, or `None` without speech. A guess
    /// gives way to a language of the user (`locales`).
    fn detect(&self, samples: &[f32], locales: &[String]) -> Option<String> {
        let languages = self.models.langs();
        if let [language] = languages[..] {
            return Some(language.to_owned());
        }
        let heard = self.detector.detect(samples, &languages)?;
        log::debug!("Speech in {} ({:.2})", heard.0, heard.1);
        let own = own_languages(locales, &languages);
        if heard.1 >= SURE || own.is_empty() || own.contains(&heard.0.as_str()) {
            return Some(heard.0);
        }
        let own = self.detector.detect(samples, &own);
        Some(likelier_language(heard, own))
    }

    /// The language to use when it cannot be heard: that of the system, or
    /// the first of the model.
    fn fallback_language(&self, locales: &[String]) -> String {
        let languages = self.models.langs();
        own_languages(locales, &languages)
            .first()
            .or(languages.first())
            .copied()
            .unwrap_or_default()
            .to_owned()
    }
}

/// Those of `languages` that the user has chosen for the system.
fn own_languages<'a>(locales: &'a [String], languages: &[&str]) -> Vec<&'a str> {
    let mut own: Vec<&str> = locales
        .iter()
        .filter_map(|locale| locale.split(['_', '.', '@', '-']).next())
        .filter(|code| languages.contains(code))
        .collect();
    own.dedup();
    own
}

/// The language `heard` without being sure, or the one of the user (`own`) if
/// it fits as well. The probability of the latter includes the languages close
/// to it: a few words of Russian may be taken for Ukrainian, but not for
/// English.
fn likelier_language(heard: (String, f32), own: Option<(String, f32)>) -> String {
    match own {
        Some(own) if own.1 >= heard.1 => own.0,
        _ => heard.0,
    }
}

/// Frees the memory of the models once they are not used for a while.
fn unload_later() {
    glib::timeout_add_once(KEEP_LOADED + Duration::from_secs(1), || {
        let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
        if loaded.as_ref().is_some_and(|(engine, used)| {
            used.elapsed() >= KEEP_LOADED && Arc::strong_count(engine) == 1
        }) {
            *loaded = None;
        }
    });
}

/// Where the files of a model are.
struct ModelPaths {
    recognizer: PathBuf,
    vad: PathBuf,
    detector: PathBuf,
    paragraphs: PathBuf,
}

/// What a recognition needs from the main thread.
struct Request {
    files: ModelPaths,
    /// The language chosen by the user.
    language: Option<String>,
    locales: Vec<String>,
}

impl Request {
    /// The model and the language of the settings.
    fn new() -> Result<Self, Error> {
        let store = Store::default();
        let model = super::selected_model();
        if !store.is_installed(model) {
            return Err(Error::NoModel);
        }
        Ok(Self {
            files: ModelPaths {
                recognizer: store.path(&model.file),
                vad: store.path(&catalog::VAD),
                detector: store.path(&catalog::LANGUAGE_DETECTOR),
                paragraphs: store.path(&catalog::PARAGRAPHS),
            },
            language: super::selected_language(model),
            locales: glib::language_names()
                .iter()
                .map(ToString::to_string)
                .collect(),
        })
    }
}

/// The text of the words, with spaces where the language has them.
fn join_words(words: &[tinyasr::Word]) -> String {
    let mut text = String::new();
    for word in words {
        if !word.join && !text.is_empty() && !text.ends_with('\n') {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    text.trim().to_owned()
}

/// Recognizes what is said in the audio file `path`. The text is empty if
/// nothing is.
pub(crate) async fn transcribe(path: String) -> Result<String, Error> {
    if super::is_fake() {
        glib::timeout_future(Duration::from_millis(500)).await;
        return Ok("Call me at 137".to_owned());
    }
    let request = Request::new()?;
    let result = gio::spawn_blocking(move || transcribe_blocking(&request, &path))
        .await
        .unwrap_or_else(|_| Err(Error::Model("the recognizer crashed".to_owned())));
    unload_later();
    result
}

fn transcribe_blocking(request: &Request, path: &str) -> Result<String, Error> {
    let source = Source::file(path)?;
    let engine = Engine::get(&request.files)?;

    // The beginning, which tells the language.
    let mut samples = Vec::new();
    let mut is_at_end = false;
    while !is_at_end && samples.len() < DETECTION_SAMPLES {
        match source.read()? {
            Chunk::Samples(chunk) => samples.extend(chunk),
            Chunk::Nothing => (),
            Chunk::End => is_at_end = true,
        }
    }
    // A chosen language is that of the user; others write in theirs.
    let language = engine
        .detect(&samples, &request.locales)
        .or_else(|| request.language.clone())
        .unwrap_or_else(|| engine.fallback_language(&request.locales));

    let mut transcription =
        tinyasr::Transcription::new(&engine.models, &language, tinyasr::DEFAULT_BEAM)
            .map_err(Error::Model)?;
    let mut words = Vec::new();
    transcription.push(&samples);
    while !is_at_end {
        words.extend(transcription.by_ref().flatten());
        match source.read()? {
            Chunk::Samples(chunk) => transcription.push(&chunk),
            Chunk::Nothing => (),
            Chunk::End => is_at_end = true,
        }
    }
    transcription.finish();
    words.extend(transcription.flatten());
    Ok(join_words(&words))
}

/// What happens during a dictation.
#[derive(Debug)]
pub(crate) enum DictationEvent {
    /// The microphone is on: what is said from now on is heard.
    Started,
    /// All the text said so far, replacing the previous one.
    Text(String),
    /// The dictation ended because of an error.
    Failed(Error),
}

/// A running dictation. Dropping it turns the microphone off at once.
#[derive(Debug)]
pub(crate) struct Dictation {
    is_stopped: Arc<AtomicBool>,
    is_cancelled: Arc<AtomicBool>,
}

impl Dictation {
    /// Turns the microphone off. The last words still come, then the events
    /// end.
    pub(crate) fn stop(&self) {
        self.is_stopped.store(true, Ordering::Relaxed);
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        self.is_cancelled.store(true, Ordering::Relaxed);
    }
}

/// Turns the microphone on and recognizes what is said. The events end when
/// the dictation does.
pub(crate) fn dictate() -> Result<(Dictation, async_channel::Receiver<DictationEvent>), Error> {
    let dictation = Dictation {
        is_stopped: Arc::default(),
        is_cancelled: Arc::default(),
    };
    let (sender, receiver) = async_channel::unbounded();
    let is_stopped = dictation.is_stopped.clone();
    let is_cancelled = dictation.is_cancelled.clone();

    let run: Box<dyn FnOnce() + Send> = if super::is_fake() {
        Box::new(move || dictate_fake(&is_stopped, &is_cancelled, &sender))
    } else {
        let request = Request::new()?;
        Box::new(move || {
            let result = Source::microphone().and_then(|source| {
                dictate_blocking(&request, &source, &is_stopped, &is_cancelled, &sender)
            });
            if let Err(e) = result {
                let _ = sender.send_blocking(DictationEvent::Failed(e));
            }
        })
    };
    // Not a thread of the pool of GIO: a dictation may take long.
    std::thread::Builder::new()
        .name("dictation".to_owned())
        .spawn(run)
        .map_err(|e| Error::Audio(e.to_string()))?;
    Ok((dictation, receiver))
}

fn dictate_blocking(
    request: &Request,
    source: &Source,
    is_stopped: &AtomicBool,
    is_cancelled: &AtomicBool,
    events: &async_channel::Sender<DictationEvent>,
) -> Result<(), Error> {
    // The microphone hears already while the models are loaded.
    let engine = Engine::get(&request.files)?;
    let mut language = request.language.clone();
    let mut session = None;
    let mut transcript = Transcript::default();
    // What was heard before the language is known.
    let mut pending: Vec<f32> = Vec::new();
    let mut looked_at = 0;
    let asked = Instant::now();
    let mut is_started = false;
    let mut is_stopping = false;
    let mut is_at_end = false;

    while !is_at_end {
        if is_cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        if !is_stopping && is_stopped.load(Ordering::Relaxed) {
            is_stopping = true;
            // What was heard until now still comes, then the end.
            source.finish();
        }
        match source.read()? {
            Chunk::Samples(chunk) => {
                pending.extend(chunk);
                if !is_started {
                    is_started = true;
                    let _ = events.send_blocking(DictationEvent::Started);
                }
            }
            Chunk::Nothing if !is_started && asked.elapsed() > MICROPHONE_START => {
                return Err(Error::Audio("the microphone gives no sound".to_owned()));
            }
            Chunk::Nothing => is_at_end = is_stopping,
            Chunk::End => is_at_end = true,
        }

        if session.is_none() {
            if language.is_none() && (is_at_end || pending.len() >= looked_at + DETECTION_STEP) {
                looked_at = pending.len();
                let speech = engine.detector.speech(&pending).map_or(0, |s| s.len());
                if speech >= DICTATION_DETECTION_SAMPLES || (is_at_end && speech > 0) {
                    language = engine.detect(&pending, &request.locales);
                } else if speech == 0 && pending.len() > DETECTION_SAMPLES {
                    // Silence; its end may be the beginning of a word.
                    pending.drain(..pending.len() - DETECTION_STEP);
                    looked_at = pending.len();
                }
                if language.is_none() && (is_at_end || pending.len() >= DETECTION_SAMPLES) {
                    language = Some(engine.fallback_language(&request.locales));
                }
            }
            let Some(language) = &language else {
                continue;
            };
            let started = Instant::now();
            session = Some(
                tinyasr::Session::new(
                    &engine.models,
                    language,
                    tinyasr::Options {
                        clock: Some(Box::new(move || started.elapsed().as_secs_f64())),
                        ..Default::default()
                    },
                )
                .map_err(Error::Model)?,
            );
        }
        let Some(session) = &mut session else {
            continue;
        };
        let mut new = session.push(&std::mem::take(&mut pending));
        if is_at_end {
            new.extend(session.finish());
        }
        if transcript.update(new) {
            let _ = events.send_blocking(DictationEvent::Text(transcript.text()));
        }
    }
    Ok(())
}

/// The words of a dictation.
#[derive(Debug, Default)]
struct Transcript {
    /// The words that do not change any more.
    committed: Vec<tinyasr::Word>,
    /// The words that still may.
    open: Vec<tinyasr::Word>,
}

impl Transcript {
    /// Whether the text may have changed.
    fn update(&mut self, events: Vec<tinyasr::Event>) -> bool {
        let mut is_changed = false;
        for event in events {
            match event {
                tinyasr::Event::Commit(words) => {
                    self.committed.extend(words);
                    self.open.clear();
                }
                tinyasr::Event::Replace(words) => {
                    self.committed = words;
                    self.open.clear();
                }
                tinyasr::Event::Partial { open, tail } => {
                    self.open = open;
                    self.open.extend(tail);
                }
                tinyasr::Event::Eou { .. } => continue,
            }
            is_changed = true;
        }
        is_changed
    }

    fn text(&self) -> String {
        let words: Vec<_> = self.committed.iter().chain(&self.open).cloned().collect();
        join_words(&words)
    }
}

/// The dictation of the end-to-end tests: "Call me at 137.", whose last word
/// comes when it is stopped.
fn dictate_fake(
    is_stopped: &AtomicBool,
    is_cancelled: &AtomicBool,
    events: &async_channel::Sender<DictationEvent>,
) {
    let _ = events.send_blocking(DictationEvent::Started);
    for text in ["Call", "Call me", "Call me at"] {
        std::thread::sleep(Duration::from_millis(100));
        if is_cancelled.load(Ordering::Relaxed) {
            return;
        }
        let _ = events.send_blocking(DictationEvent::Text(text.to_owned()));
    }
    while !is_stopped.load(Ordering::Relaxed) {
        if is_cancelled.load(Ordering::Relaxed) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = events.send_blocking(DictationEvent::Text("Call me at 137.".to_owned()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, join: bool) -> tinyasr::Word {
        tinyasr::Word {
            text: text.to_owned(),
            start: 0.0,
            end: 0.0,
            join,
        }
    }

    #[test]
    fn words_are_joined_as_the_language_does() {
        let words = [word("Hello,", false), word("Alice.", false)];
        assert_eq!(join_words(&words), "Hello, Alice.");
        assert_eq!(join_words(&[word("你", true), word("好", true)]), "你好");
        // Paragraphs, and none at the end.
        let words = [
            word("One.", false),
            word("\n\n", true),
            word("Two.", false),
            word("\n", true),
        ];
        assert_eq!(join_words(&words), "One.\n\nTwo.");
        assert_eq!(join_words(&[]), "");
    }

    #[test]
    fn a_guessed_language_gives_way_to_the_one_of_the_user() {
        let locales = ["ru_RU.UTF-8", "ru_RU", "ru", "C"].map(str::to_owned);
        assert_eq!(own_languages(&locales, &["en", "ru", "uk"]), ["ru"]);
        assert!(own_languages(&locales, &["en", "de"]).is_empty());

        let heard = |code: &str, probability| (code.to_owned(), probability);
        let own = |probability| Some(heard("ru", probability));
        assert_eq!(likelier_language(heard("uk", 0.37), own(0.51)), "ru");
        assert_eq!(likelier_language(heard("en", 0.27), own(0.02)), "en");
        assert_eq!(likelier_language(heard("en", 0.27), None), "en");
    }

    #[test]
    fn the_open_words_of_a_dictation_are_replaced() {
        use tinyasr::Event;

        let mut transcript = Transcript::default();
        assert!(!transcript.update(vec![Event::Eou { at: 1.0, p: 0.5 }]));
        assert!(transcript.update(vec![Event::Partial {
            open: vec![word("Call", false)],
            tail: vec![word("be", false)],
        }]));
        assert_eq!(transcript.text(), "Call be");
        transcript.update(vec![Event::Partial {
            open: vec![word("Call", false), word("me", false)],
            tail: vec![],
        }]);
        assert_eq!(transcript.text(), "Call me");
        transcript.update(vec![
            Event::Commit(vec![word("Call", false), word("me.", false)]),
            Event::Partial {
                open: vec![],
                tail: vec![word("Now", false)],
            },
        ]);
        assert_eq!(transcript.text(), "Call me. Now");
        transcript.update(vec![Event::Replace(vec![word("Call me now.", false)])]);
        assert_eq!(transcript.text(), "Call me now.");
    }

    /// Recognizes real speech: `PAPER_PLANE_SPEECH_MODELS` is a directory with
    /// the uncompressed files of `en-ru-uk`, `PAPER_PLANE_SPEECH_AUDIO` a
    /// recording and `PAPER_PLANE_SPEECH_WORD` a word said in it. Skipped
    /// without them, as the models are not in the repository.
    #[test]
    fn real_speech_is_recognized() {
        let var = |name: &str| std::env::var(format!("PAPER_PLANE_SPEECH_{name}")).ok();
        let (Some(dir), Some(audio), Some(word)) = (var("MODELS"), var("AUDIO"), var("WORD"))
        else {
            eprintln!("No speech models: skipping");
            return;
        };
        let dir = PathBuf::from(dir);
        let request = Request {
            files: ModelPaths {
                recognizer: dir.join("en-ru-uk.tzf"),
                vad: dir.join(catalog::VAD.name),
                detector: dir.join(catalog::LANGUAGE_DETECTOR.name),
                paragraphs: dir.join(catalog::PARAGRAPHS.name),
            },
            language: None,
            locales: vec!["C".to_owned()],
        };

        let text = transcribe_blocking(&request, &audio).unwrap();
        eprintln!("transcript: {text}");
        assert!(text.contains(&word));

        // The same as a dictation.
        let (sender, receiver) = async_channel::unbounded();
        let no = AtomicBool::new(false);
        let source = Source::file(&audio).unwrap();
        dictate_blocking(&request, &source, &no, &no, &sender).unwrap();
        drop(sender);
        let mut texts = Vec::new();
        while let Ok(event) = receiver.recv_blocking() {
            match event {
                DictationEvent::Started => assert!(texts.is_empty()),
                DictationEvent::Text(text) => texts.push(text),
                DictationEvent::Failed(e) => panic!("{e}"),
            }
        }
        assert!(texts.len() > 3, "the text does not grow: {texts:?}");
        eprintln!("dictation: {}", texts.last().unwrap());
        assert!(texts.last().unwrap().contains(&word));
    }
}
