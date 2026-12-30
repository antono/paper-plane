//! The downloaded models.

use std::cell::Cell;
use std::cell::RefCell;
use std::path::Path;
use std::path::PathBuf;

use gettextrs::gettext;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
#[cfg(feature = "speech")]
use soup::prelude::*;

use super::catalog::Model;
use super::catalog::ModelFile;
use super::catalog::MODELS;
use crate::utils;

/// How much is read from the network at once.
#[cfg(feature = "speech")]
const CHUNK_SIZE: usize = 64 * 1024;
/// After how many seconds without an answer a download fails.
#[cfg(feature = "speech")]
const TIMEOUT_SECONDS: u32 = 30;

/// Why a download failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DownloadError {
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Failed(String),
}

impl From<glib::Error> for DownloadError {
    fn from(error: glib::Error) -> Self {
        Self::Failed(error.message().to_owned())
    }
}

impl From<std::io::Error> for DownloadError {
    fn from(error: std::io::Error) -> Self {
        Self::Failed(error.to_string())
    }
}

mod imp {
    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::Store)]
    pub(crate) struct Store {
        pub(super) directory: RefCell<PathBuf>,
        pub(super) cancellable: RefCell<Option<gio::Cancellable>>,
        /// Whether a model is being downloaded.
        #[property(get)]
        pub(super) is_downloading: Cell<bool>,
        /// How much of it is there, up to 1.
        #[property(get)]
        pub(super) progress: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Store {
        const NAME: &'static str = "PaplSpeechStore";
        type Type = super::Store;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Store {}
}

glib::wrapper! {
    pub(crate) struct Store(ObjectSubclass<imp::Store>);
}

impl Default for Store {
    /// The store of the application.
    fn default() -> Self {
        thread_local! {
            static STORE: Store = Store::new(utils::data_dir().join("speech"));
        }
        STORE.with(Clone::clone)
    }
}

impl Store {
    fn new(directory: PathBuf) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().directory.replace(directory);
        obj
    }

    pub(crate) fn path(&self, file: &ModelFile) -> PathBuf {
        self.imp().directory.borrow().join(file.name)
    }

    /// Whether all the files of `model` are there. Only whole files that
    /// were checked get their name.
    pub(crate) fn is_installed(&self, model: &Model) -> bool {
        model.files().iter().all(|file| self.path(file).is_file())
    }

    /// Downloads the files of `model` that are not there yet.
    pub(crate) async fn download(&self, model: &Model) -> Result<(), DownloadError> {
        let files = model.files().map(|file| (file, file.url()));
        self.download_files(&files).await
    }

    async fn download_files(&self, files: &[(ModelFile, String)]) -> Result<(), DownloadError> {
        let imp = self.imp();
        if imp.is_downloading.get() {
            return Err(DownloadError::Failed(gettext(
                "Another speech model is being downloaded",
            )));
        }
        let cancellable = gio::Cancellable::new();
        imp.cancellable.replace(Some(cancellable.clone()));
        self.set_progress(0.0);
        imp.is_downloading.set(true);
        self.notify_is_downloading();

        let result = self.download_missing(files, &cancellable).await;

        imp.cancellable.replace(None);
        imp.is_downloading.set(false);
        self.notify_is_downloading();
        if cancellable.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        result
    }

    /// There is nothing to download with in this build.
    #[cfg(not(feature = "speech"))]
    async fn download_missing(
        &self,
        _files: &[(ModelFile, String)],
        _cancellable: &gio::Cancellable,
    ) -> Result<(), DownloadError> {
        Err(DownloadError::Failed(
            "speech recognition is not available in this build".to_owned(),
        ))
    }

    #[cfg(feature = "speech")]
    async fn download_missing(
        &self,
        files: &[(ModelFile, String)],
        cancellable: &gio::Cancellable,
    ) -> Result<(), DownloadError> {
        std::fs::create_dir_all(&*self.imp().directory.borrow())?;
        let missing: Vec<_> = files
            .iter()
            .filter(|(file, _)| !self.path(file).is_file())
            .collect();
        let total: u64 = missing.iter().map(|(file, _)| file.size).sum();
        let session = soup::Session::builder().timeout(TIMEOUT_SECONDS).build();

        let mut before = 0;
        for (file, url) in missing {
            let path = self.path(file);
            let archive = path.with_file_name(format!("{}.gz.part", file.name));
            let result = self
                .download_file(&session, file, url, &archive, cancellable, |received| {
                    self.set_progress((before + received) as f64 / total as f64);
                })
                .await;
            let result = match result {
                Ok(()) => {
                    let archive = archive.clone();
                    gio::spawn_blocking(move || unpack(&archive, &path))
                        .await
                        .unwrap_or_else(|_| Err(std::io::Error::other("unpacking crashed").into()))
                }
                Err(e) => Err(e),
            };
            let _ = std::fs::remove_file(&archive);
            result?;
            before += file.size;
        }
        Ok(())
    }

    /// Downloads `url` to `archive` and checks that it is `file`.
    #[cfg(feature = "speech")]
    async fn download_file(
        &self,
        session: &soup::Session,
        file: &ModelFile,
        url: &str,
        archive: &Path,
        cancellable: &gio::Cancellable,
        progress: impl Fn(u64),
    ) -> Result<(), DownloadError> {
        let message =
            soup::Message::new("GET", url).map_err(|e| DownloadError::Failed(e.to_string()))?;
        // The hash is that of the compressed file.
        message.disable_feature(soup::ContentDecoder::static_type());

        let input = cancelled_by(
            cancellable,
            session.send_future(&message, glib::Priority::DEFAULT),
        )
        .await??;
        if message.status() != soup::Status::Ok {
            return Err(DownloadError::Failed(format!(
                "HTTP {}",
                message.status_code()
            )));
        }

        let output = gio::File::for_path(archive)
            .replace_future(
                None,
                false,
                gio::FileCreateFlags::PRIVATE | gio::FileCreateFlags::REPLACE_DESTINATION,
                glib::Priority::DEFAULT,
            )
            .await?;
        let mut checksum = glib::Checksum::new(glib::ChecksumType::Sha256)
            .ok_or_else(|| DownloadError::Failed("no SHA-256".to_owned()))?;
        let mut received = 0;
        loop {
            let bytes = cancelled_by(
                cancellable,
                input.read_bytes_future(CHUNK_SIZE, glib::Priority::DEFAULT),
            )
            .await??;
            if bytes.is_empty() {
                break;
            }
            received += bytes.len() as u64;
            if received > file.size {
                break;
            }
            checksum.update(&bytes);
            output
                .write_all_future(bytes, glib::Priority::DEFAULT)
                .await
                .map_err(|(_, e)| e)?;
            progress(received);
        }
        output.close_future(glib::Priority::DEFAULT).await?;

        if received != file.size || checksum.string().as_deref() != Some(file.sha256) {
            log::warn!("{url} is not the expected file ({received} bytes)");
            return Err(DownloadError::Failed(gettext(
                "The downloaded file is damaged",
            )));
        }
        Ok(())
    }

    /// Ends the running download.
    pub(crate) fn cancel(&self) {
        if let Some(cancellable) = &*self.imp().cancellable.borrow() {
            cancellable.cancel();
        }
    }

    /// Removes all the models.
    pub(crate) fn remove_all(&self) {
        let shared = MODELS[0].files().into_iter();
        for file in shared.chain(MODELS.iter().map(|model| model.file)) {
            match std::fs::remove_file(self.path(&file)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    log::warn!("Failed to remove {}: {e}", file.name);
                }
                _ => (),
            }
        }
    }

    fn set_progress(&self, progress: f64) {
        self.imp().progress.set(progress);
        self.notify_progress();
    }
}

/// The result of `future`, unless `cancellable` is cancelled before.
#[cfg(feature = "speech")]
async fn cancelled_by<T>(
    cancellable: &gio::Cancellable,
    future: impl std::future::Future<Output = T>,
) -> Result<T, DownloadError> {
    let future = std::pin::pin!(future);
    let cancelled = std::pin::pin!(cancellable.future());
    match futures::future::select(future, cancelled).await {
        futures::future::Either::Left((result, _)) => Ok(result),
        futures::future::Either::Right(_) => Err(DownloadError::Cancelled),
    }
}

/// Unpacks the gzip file `archive` to `path`, which exists only once it is
/// complete.
#[cfg(feature = "speech")]
fn unpack(archive: &Path, path: &Path) -> Result<(), DownloadError> {
    let part = path.with_extension("part");
    let result = (|| {
        let input = gio::File::for_path(archive).read(gio::Cancellable::NONE)?;
        let decompressor = gio::ZlibDecompressor::new(gio::ZlibCompressorFormat::Gzip);
        let output = gio::File::for_path(&part).replace(
            None,
            false,
            gio::FileCreateFlags::PRIVATE | gio::FileCreateFlags::REPLACE_DESTINATION,
            gio::Cancellable::NONE,
        )?;
        output.splice(
            &gio::ConverterInputStream::new(&input, &decompressor),
            gio::OutputStreamSpliceFlags::CLOSE_SOURCE | gio::OutputStreamSpliceFlags::CLOSE_TARGET,
            gio::Cancellable::NONE,
        )?;
        std::fs::rename(&part, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::test_support::isolated;

    /// "137 137 137\n", compressed.
    fn archive() -> Vec<u8> {
        let input = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_static(b"137 137 137\n"));
        let compressor = gio::ZlibCompressor::new(gio::ZlibCompressorFormat::Gzip, 9);
        let output = gio::MemoryOutputStream::new_resizable();
        output
            .splice(
                &gio::ConverterInputStream::new(&input, &compressor),
                gio::OutputStreamSpliceFlags::CLOSE_TARGET,
                gio::Cancellable::NONE,
            )
            .unwrap();
        output.steal_as_bytes().to_vec()
    }

    #[test]
    fn models_are_downloaded_checked_and_unpacked() {
        isolated(|| {
            let body = archive();
            let hash = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &body).unwrap();
            let good = ModelFile {
                name: "good.bin",
                size: body.len() as u64,
                sha256: Box::leak(hash.to_string().into_boxed_str()),
            };
            let damaged = ModelFile {
                name: "damaged.bin",
                sha256: "137",
                ..good
            };

            let server = glib::Object::new::<soup::Server>();
            let served = body.clone();
            server.add_handler(Some("/file.gz"), move |_, message, _, _| {
                message.set_status(200, None);
                message.set_response(Some("application/gzip"), soup::MemoryUse::Copy, &served);
            });
            server
                .listen_local(0, soup::ServerListenOptions::IPV4_ONLY)
                .unwrap();
            let url = format!("{}file.gz", server.uris()[0].to_str());
            let missing_url = format!("{}missing.gz", server.uris()[0].to_str());

            let dir = temp_dir::TempDir::new().unwrap();
            let store = Store::new(dir.path().join("speech"));
            let context = glib::MainContext::ref_thread_default();
            let download = |file: ModelFile, url: &str| {
                context.block_on(store.download_files(&[(file, url.to_owned())]))
            };
            let entries = || {
                let mut names: Vec<_> = std::fs::read_dir(dir.path().join("speech"))
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect();
                names.sort();
                names
            };

            // Nothing is left of a file that is not the expected one.
            assert!(download(damaged, &url).is_err());
            assert!(entries().is_empty(), "{:?}", entries());
            let error = download(good, &missing_url).unwrap_err();
            assert_eq!(error.to_string(), "HTTP 404");
            assert!(entries().is_empty(), "{:?}", entries());
            assert!(!store.is_downloading());

            download(good, &url).unwrap();
            assert_eq!(store.progress(), 1.0);
            assert_eq!(entries(), ["good.bin"]);
            assert_eq!(std::fs::read(store.path(&good)).unwrap(), b"137 137 137\n");

            // A file that is there is not downloaded again.
            ServerExt::disconnect(&server);
            download(good, &url).unwrap();

            // A download can be cancelled.
            std::fs::remove_file(store.path(&good)).unwrap();
            store.connect_is_downloading_notify(|store| store.cancel());
            assert!(matches!(
                download(good, &url),
                Err(DownloadError::Cancelled)
            ));
            assert!(entries().is_empty(), "{:?}", entries());
        });
    }
}
