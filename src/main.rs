// On Android the Java glue of GTK loads the application as a library and
// calls its C `main`, see `android_main`.
#![cfg_attr(target_os = "android", no_main)]

#[cfg(any(target_os = "android", test))]
mod android_data;
#[cfg(target_os = "android")]
mod android_intl;
#[cfg(target_os = "android")]
mod android_notifications;
#[cfg(any(target_os = "android", test))]
mod android_tz;
mod application;
mod automation;
mod ui;
#[rustfmt::skip]
#[allow(clippy::all)]
// The Android build has no data directory: the paths go unused there.
#[cfg_attr(target_os = "android", allow(dead_code))]
mod config;
mod expressions;
mod hotkeys;
mod i18n;
mod mcp;
mod model;
mod rich_message;
mod search;
mod speech;
mod strings;
mod telegram_api;
mod types;
mod utils;

use std::borrow::Cow;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::OnceLock;

use gettextrs::gettext;
use gettextrs::LocaleCategory;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use temp_dir::TempDir;

use self::application::Application;

pub(crate) static APPLICATION_OPTS: OnceLock<ApplicationOptions> = OnceLock::new();
pub(crate) static TEMP_DIR: OnceLock<PathBuf> = OnceLock::new();
/// Whether the application was started without a window, for MCP clients.
pub(crate) static HEADLESS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(not(target_os = "android"))]
fn main() -> glib::ExitCode {
    run()
}

/// The entry point of the Android build, which pixiewood packs as a shared
/// library: the activity of GTK calls `main` once it has set up the process.
#[cfg(target_os = "android")]
#[export_name = "main"]
pub extern "C" fn android_main(
    _argc: libc::c_int,
    _argv: *const *const libc::c_char,
) -> libc::c_int {
    // Android sets no HOME (GLib takes /data, of the passwd entry), no
    // XDG_CACHE_HOME and no TMPDIR: the cache of GLib, of Fontconfig and the
    // temporary files would go to directories that applications cannot write
    // to. They go to the internal directories of the application instead.
    // No other thread of the application runs yet.
    if let Some(app_dir) = android_app_dir() {
        let cache = app_dir.join("cache");
        if std::env::var_os("HOME").is_none() {
            std::env::set_var("HOME", app_dir.join("files"));
        }
        if std::env::var_os("XDG_CACHE_HOME").is_none() {
            std::env::set_var("XDG_CACHE_HOME", &cache);
        }
        if std::env::var_os("TMPDIR").is_none() {
            std::env::set_var("TMPDIR", &cache);
        }
    }
    if std::env::var_os("RUST_LOG").is_none() {
        // Info would give TDLib verbosity 3, which floods the 256 KiB of
        // logcat (src/model/client.rs).
        std::env::set_var("RUST_LOG", "warn");
    }
    redirect_stdio_to_logcat();
    // Before anything reads the directories.
    if let Some(app_dir) = android_app_dir() {
        android_data::set_up(&app_dir.join("no_backup"));
    }
    set_android_locale();
    if std::env::var_os("TZ").is_none() {
        if let Some(zone) = android_property(c"persist.sys.timezone") {
            android_tz::set_up(&zone, &glib::user_cache_dir().join("zoneinfo"));
        }
    }
    eprintln!(
        "Directories: data {:?}, cache {:?}, config {:?}, home {:?}, LANG {:?}",
        glib::user_data_dir(),
        glib::user_cache_dir(),
        glib::user_config_dir(),
        glib::home_dir(),
        std::env::var_os("LANG"),
    );
    libc::c_int::from(run())
}

/// The internal directory of the application, `/data/data/<package>`: the
/// process is named after the package.
#[cfg(target_os = "android")]
fn android_app_dir() -> Option<PathBuf> {
    let cmdline = std::fs::read("/proc/self/cmdline").ok()?;
    let package = cmdline.split(|&b| b == 0).next()?;
    let package = std::str::from_utf8(package).ok()?.split(':').next()?;
    let dir = PathBuf::from("/data/data").join(package);
    dir.is_dir().then_some(dir)
}

/// The value of a property of the Android system, if it is set.
#[cfg(target_os = "android")]
fn android_property(name: &std::ffi::CStr) -> Option<String> {
    // PROP_VALUE_MAX
    let mut value = [0 as libc::c_char; 92];
    // SAFETY: the buffer has room for PROP_VALUE_MAX bytes.
    let len = unsafe { libc::__system_property_get(name.as_ptr(), value.as_mut_ptr()) };
    (len > 0).then(|| {
        // SAFETY: the property is NUL-terminated.
        unsafe { std::ffi::CStr::from_ptr(value.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    })
}

/// Android sets no `LANG`: without it the locale is unknown, and the login
/// selects no country. The locale of the system (as `en-US`) gives it.
#[cfg(target_os = "android")]
fn set_android_locale() {
    if std::env::var_os("LANG").is_some() {
        return;
    }
    let locale = android_property(c"persist.sys.locale")
        .or_else(|| android_property(c"ro.product.locale"))
        .unwrap_or_else(|| "en-US".to_owned());
    // `en-US` → `en_US.UTF-8`; a script (`sr-Latn-RS`) is left out.
    let mut parts = locale.split('-');
    let language = parts.next().unwrap_or("en");
    let region = parts.filter(|part| part.len() == 2).last();
    let lang = match region {
        Some(region) => format!("{language}_{region}.UTF-8"),
        None => format!("{language}.UTF-8"),
    };
    // No other thread of the application but the logger runs yet, and it
    // does not read the environment.
    std::env::set_var("LANG", lang);
}

/// Android drops what a process writes to its standard output and error:
/// they go to logcat instead, under the tag `paperplane`, the logs of the
/// application and of TDLib included.
#[cfg(target_os = "android")]
fn redirect_stdio_to_logcat() {
    use std::io::BufRead;
    use std::os::fd::FromRawFd;

    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(
            prio: libc::c_int,
            tag: *const libc::c_char,
            text: *const libc::c_char,
        ) -> libc::c_int;
    }
    const ANDROID_LOG_INFO: libc::c_int = 4;

    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two descriptors of the pipe.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    // SAFETY: the descriptors were just opened.
    unsafe {
        libc::dup2(fds[1], libc::STDOUT_FILENO);
        libc::dup2(fds[1], libc::STDERR_FILENO);
        libc::close(fds[1]);
    }
    // SAFETY: the read end of the pipe is owned by the file from now on.
    let reader = std::io::BufReader::new(unsafe { std::fs::File::from_raw_fd(fds[0]) });
    std::thread::spawn(move || {
        let tag = c"paperplane";
        for line in reader.split(b'\n').map_while(Result::ok) {
            let mut line = line;
            line.retain(|&b| b != 0);
            line.push(0);
            // SAFETY: both strings end with a NUL byte.
            unsafe {
                __android_log_write(ANDROID_LOG_INFO, tag.as_ptr(), line.as_ptr().cast());
            }
        }
    });
}

fn run() -> glib::ExitCode {
    // The bridge of MCP clients is a small program of its own: it never
    // starts GTK nor TDLib (see `mcp::bridge`).
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--mcp") {
        std::process::exit(mcp::run_bridge());
    }

    // Prepare i18n before anything is translated, the descriptions of the
    // command line options included, and before any other thread runs.
    // SAFETY: no other thread runs yet, so nothing reads the environment or
    // the locale while setlocale() changes them.
    unsafe { gettextrs::setlocale(LocaleCategory::LcAll, "") };
    gettextrs::bindtextdomain(config::GETTEXT_PACKAGE, config::LOCALEDIR)
        .expect("Unable to bind the text domain");
    gettextrs::textdomain(config::GETTEXT_PACKAGE).expect("Unable to switch to the text domain");

    let app = setup_cli(Application::default());

    // Command line handling
    app.connect_handle_local_options(|app, dict| {
        if dict.contains("mcp") {
            // `--mcp` given after another option.
            std::process::exit(mcp::run_bridge());
        }
        if dict.contains("version") {
            // Print version ...
            println!("paper-plane {}", config::VERSION);
            // ... and exit application.
            std::ops::ControlFlow::Break(glib::ExitCode::from(1))
        } else {
            adw::init().expect("Failed to init GTK/libadwaita");
            ui::init();

            glib::set_application_name("Paper Plane");

            register_resources();

            let log_filter = match dict.lookup::<String>("log-level") {
                Ok(Some(level)) => match log::Level::from_str(&level) {
                    Ok(level) => level.as_str().to_owned(),
                    Err(e) => {
                        eprintln!("Invalid log level '{level}': {e}");
                        return std::ops::ControlFlow::Break(glib::ExitCode::from(1));
                    }
                },
                // Without the option, a filter of the environment (as
                // `warn,paper_plane::ui::session::content::chat_history=debug`
                // of the end-to-end tests), else the standard level.
                Ok(None) => std::env::var("RUST_LOG")
                    .ok()
                    .filter(|filter| !filter.is_empty())
                    .unwrap_or_else(|| log::Level::Warn.as_str().to_owned()),
                Err(e) => {
                    eprintln!("Could not read log-level option: {e}");
                    return std::ops::ControlFlow::Break(glib::ExitCode::from(1));
                }
            };

            let mut application_opts = ApplicationOptions::default();

            std::env::set_var("RUST_LOG", &log_filter);
            pretty_env_logger::init();

            if dict.contains("test-dc") {
                application_opts.test_dc = true;
            }

            let client_id = match dict.lookup("client-id") {
                Ok(client_id) => client_id,
                Err(e) => {
                    log::error!("Could not read client-id option: {e}");
                    return std::ops::ControlFlow::Break(glib::ExitCode::from(1));
                }
            };
            let client_secret = match dict.lookup("client-secret") {
                Ok(client_secret) => client_secret,
                Err(e) => {
                    log::error!("Could not read client-secret option: {e}");
                    return std::ops::ControlFlow::Break(glib::ExitCode::from(1));
                }
            };

            match (client_id, client_secret) {
                (Some(client_id), Some(client_secret)) => {
                    application_opts.client_id = client_id;
                    application_opts.client_secret = Cow::Owned(client_secret);
                }
                (None, None) => {
                    let path = glib::user_config_dir()
                        .join(app_dir_name(config::PROFILE))
                        .join(telegram_api::FILE_NAME);
                    match telegram_api::load(&path) {
                        Ok(Some(credentials)) => {
                            application_opts.client_id = credentials.id;
                            application_opts.client_secret = Cow::Owned(credentials.hash);
                        }
                        Ok(None) => (),
                        Err(e) => log::error!(
                            "Using the builtin Telegram API credentials, {}: {e}",
                            path.display()
                        ),
                    }
                }
                _ => {
                    log::error!("Both client-id and client-secret must be set together");
                    return std::ops::ControlFlow::Break(glib::ExitCode::from(1));
                }
            };

            APPLICATION_OPTS.set(application_opts).unwrap();

            if dict.contains("headless") {
                // Registering runs the startup of the primary instance, so
                // only once everything above is ready.
                match app.register(gio::Cancellable::NONE) {
                    // Paper Plane already runs: it serves the MCP clients.
                    Ok(()) if app.is_remote() => {
                        return std::ops::ControlFlow::Break(glib::ExitCode::SUCCESS)
                    }
                    Ok(()) => HEADLESS.store(true, std::sync::atomic::Ordering::Relaxed),
                    Err(e) => {
                        log::error!("Could not register the application: {e}");
                        return std::ops::ControlFlow::Break(glib::ExitCode::FAILURE);
                    }
                }
            }

            std::ops::ControlFlow::Continue(())
        }
    });

    // Create temp directory.
    // This value must live during the entire execution of the app.
    let temp_dir = TempDir::with_prefix("paper-plane");
    match &temp_dir {
        Ok(temp_dir) => {
            TEMP_DIR.set(temp_dir.path().to_path_buf()).unwrap();
        }
        Err(e) => {
            log::warn!("Error creating temp directory: {e:?}");
        }
    }

    let exit_code = app.run();

    // libtdjson destroys its global client manager through C++ static
    // destructors during process teardown, which races against its
    // still-running worker threads, leaving the process hanging or
    // segfaulting after the window is closed. Everything is already
    // persisted at this point (tdlib writes its database incrementally),
    // so terminate the process without running any destructors.
    drop(temp_dir);
    unsafe { libc::_exit(exit_code.get().into()) }
}

/// Global options for the application
#[derive(Debug)]
pub(crate) struct ApplicationOptions {
    pub(crate) data_dir: PathBuf,
    pub(crate) test_dc: bool,
    pub(crate) client_id: i32,
    pub(crate) client_secret: Cow<'static, str>,
}
impl Default for ApplicationOptions {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from(glib::user_data_dir().to_str().unwrap())
                .join(app_dir_name(config::PROFILE)),
            test_dc: Default::default(),
            client_id: config::TG_API_ID,
            client_secret: Cow::Borrowed(config::TG_API_HASH),
        }
    }
}

/// The directory of the application in the user data directory, with the
/// Telegram accounts, and in the user configuration directory.
/// The development builds have their own, so that a build being debugged
/// never holds the database of the installed application: TDLib locks it,
/// and the other one then shows an empty window.
fn app_dir_name(profile: &str) -> &'static str {
    if profile == "Devel" {
        "paper-plane-devel"
    } else {
        "paper-plane"
    }
}

fn setup_cli<A: IsA<gio::Application>>(app: A) -> A {
    app.add_main_option(
        "version",
        b'v'.into(),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        &gettext("Prints application version"),
        None,
    );

    app.add_main_option(
        "log-level",
        b'l'.into(),
        glib::OptionFlags::NONE,
        glib::OptionArg::String,
        &gettext("Specify the minimum log level"),
        Some("error|warn|info|debug|trace"),
    );

    app.add_main_option(
        "client-id",
        b'c'.into(),
        glib::OptionFlags::NONE,
        glib::OptionArg::Int,
        &gettext("Override the builtin client id"),
        None,
    );

    app.add_main_option(
        "client-secret",
        b's'.into(),
        glib::OptionFlags::NONE,
        glib::OptionArg::String,
        &gettext("Override the builtin client secret"),
        None,
    );

    app.add_main_option(
        "mcp",
        b'\0'.into(),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        &gettext("Connect an MCP client on stdio to Paper Plane, starting it if needed"),
        None,
    );

    app.add_main_option(
        "headless",
        b'\0'.into(),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        &gettext("Start without a window, for MCP clients"),
        None,
    );

    app.add_main_option(
        "test-dc",
        b't'.into(),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        &gettext("Whether to use a test data center on first account"),
        None,
    );

    app
}

/// Registers the resources of the application, from the data directory.
#[cfg(not(target_os = "android"))]
fn register_resources() {
    gio::resources_register(
        &gio::Resource::load(config::RESOURCES_FILE).expect("Could not load gresource file"),
    );
    gio::resources_register(
        &gio::Resource::load(config::UI_RESOURCES_FILE).expect("Could not load UI gresource file"),
    );
}

/// Registers the resources of the application, built into the library: an
/// Android application has no data directory of its own to load them from.
#[cfg(target_os = "android")]
fn register_resources() {
    for data in [
        &include_bytes!(env!("PAPER_PLANE_RESOURCES"))[..],
        &include_bytes!(env!("PAPER_PLANE_UI_RESOURCES"))[..],
    ] {
        gio::resources_register(
            &gio::Resource::from_data(&glib::Bytes::from_static(data))
                .expect("Could not load built-in gresource"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A development build keeps its accounts apart from the installed
    /// application, which a debugged build used to lock out.
    #[test]
    fn development_builds_have_their_own_accounts() {
        assert_eq!(app_dir_name("Devel"), "paper-plane-devel");
        assert_eq!(app_dir_name(""), "paper-plane");
    }
}
