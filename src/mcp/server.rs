//! The Unix socket of the MCP server: who may connect, and the connections.

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::rc::Rc;
use std::time::Duration;
use std::time::Instant;

use futures::future::Either;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use super::auth;
use super::protocol;
use super::Mode;
use crate::application::Application;
use crate::utils;

/// The longest line of the handshake: the version and a token.
const MAX_HANDSHAKE: usize = 256;
/// The longest message of a client.
const MAX_MESSAGE: usize = 1024 * 1024;
/// How long a client may take to send its token.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an answer to a wrong token is delayed.
const FAILURE_DELAY: Duration = Duration::from_millis(500);
/// After this many wrong tokens within [`FAILURE_WINDOW`], every connection
/// is refused until the window has passed.
const MAX_FAILURES: usize = 10;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);
/// How long Paper Plane started for MCP clients stays without one, 60
/// seconds unless `PAPER_PLANE_MCP_IDLE_QUIT` gives another number of seconds
/// (the end-to-end tests).
fn idle_quit() -> Duration {
    let seconds = std::env::var("PAPER_PLANE_MCP_IDLE_QUIT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    Duration::from_secs(seconds)
}

/// A client connected now.
struct Connection {
    client: auth::Client,
    stream: gio::SocketConnection,
    outgoing: async_channel::Sender<String>,
}

#[derive(Default)]
struct State {
    service: RefCell<Option<gio::SocketService>>,
    connections: RefCell<HashMap<u64, Connection>>,
    next_id: Cell<u64>,
    failures: RefCell<VecDeque<Instant>>,
    listeners: RefCell<Vec<Box<dyn Fn() -> bool>>>,
    idle_generation: Cell<u64>,
    /// Connections accepted whose client is not known yet: they keep
    /// Paper Plane started for MCP clients from quitting, see [`Pending`].
    pending: Cell<usize>,
}

/// A connection in its handshake. Paper Plane started for MCP clients
/// quits when no client is connected for a while; a bridge that connected
/// just before that lost the connection in its handshake ("connection reset
/// by peer"). Once the handshake is over without a client, the wait for
/// one starts again.
struct Pending(Rc<State>);

impl Pending {
    fn new(state: &Rc<State>) -> Self {
        state.pending.set(state.pending.get() + 1);
        Self(state.clone())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        let state = &self.0;
        state.pending.set(state.pending.get() - 1);
        if state.pending.get() == 0 && state.connections.borrow().is_empty() {
            schedule_idle_quit();
        }
    }
}

thread_local! {
    static STATE: Rc<State> = Rc::default();
    static SETTINGS: RefCell<Option<gio::Settings>> = const { RefCell::new(None) };
}

fn state() -> Rc<State> {
    STATE.with(Rc::clone)
}

fn application() -> Option<Application> {
    gio::Application::default().and_downcast::<Application>()
}

/// Starts the server when the preferences ask for it, and follows them.
pub(crate) fn setup() {
    let settings = super::settings();
    settings.connect_changed(Some("mcp-mode"), |_, _| apply_mode());
    settings.connect_changed(Some("mcp-clients"), |settings, _| {
        close_revoked(&auth::clients(settings));
    });
    // The handlers live as long as the settings object.
    SETTINGS.with(|cell| cell.replace(Some(settings)));
    apply_mode();
}

/// The token hashes of the clients connected now.
pub(crate) fn connected_clients() -> Vec<String> {
    state()
        .connections
        .borrow()
        .values()
        .map(|connection| connection.client.token_hash.clone())
        .collect()
}

pub(crate) fn connection_count() -> usize {
    state().connections.borrow().len()
}

/// Calls `f` when a client connects or leaves, while `f` returns true.
pub(crate) fn connect_connections_changed(f: impl Fn() -> bool + 'static) {
    state().listeners.borrow_mut().push(Box::new(f));
}

fn notify_listeners() {
    let state = state();
    let mut listeners = state.listeners.take();
    listeners.retain(|listener| listener());
    // Listeners added meanwhile come after the others.
    let added = state.listeners.replace(listeners);
    state.listeners.borrow_mut().extend(added);
}

/// Ends a connection: its next read sees the end of the stream, even while
/// one is pending, which `close()` would refuse.
fn disconnect(stream: &gio::SocketConnection) {
    let _ = stream.socket().shutdown(true, true);
}

fn apply_mode() {
    let state = state();
    match Mode::current() {
        Mode::Off => stop(&state),
        mode => {
            if state.service.borrow().is_none() {
                if let Err(e) = start(&state) {
                    log::warn!("mcp: could not start the server: {e}");
                    return;
                }
                log::info!(
                    "mcp: listening on {} ({mode:?})",
                    super::socket_path().display()
                );
            }
            // The tools depend on the mode.
            let message = protocol::notification("notifications/tools/list_changed");
            for connection in state.connections.borrow().values() {
                let _ = connection.outgoing.try_send(message.clone());
            }
        }
    }
    if let Some(app) = application() {
        if app.is_mcp_only() {
            schedule_idle_quit();
        }
    }
}

/// Makes sure the directory of the socket is a directory of the user that
/// nobody else can enter.
fn prepare_dir() -> Result<(), String> {
    let dir = super::socket_dir();
    match std::fs::symlink_metadata(&dir) {
        Ok(metadata) => {
            if !metadata.file_type().is_dir() {
                return Err(format!("{} is not a directory", dir.display()));
            }
            // SAFETY: getuid() cannot fail.
            if metadata.uid() != unsafe { libc::getuid() } {
                return Err(format!("{} belongs to another user", dir.display()));
            }
            if metadata.mode() & 0o077 != 0 {
                std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                    .map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir)
            .map_err(|e| format!("{}: {e}", dir.display())),
        Err(e) => Err(format!("{}: {e}", dir.display())),
    }
}

/// The longest path of a Unix socket: `sun_path` holds 108 bytes with the
/// terminating zero, and a longer one would be cut silently.
const MAX_SOCKET_PATH: usize = 107;

fn start(state: &Rc<State>) -> Result<(), String> {
    let path = super::socket_path();
    if path.as_os_str().len() > MAX_SOCKET_PATH {
        return Err(format!(
            "the path of the socket is longer than {MAX_SOCKET_PATH} bytes: {}",
            path.display()
        ));
    }
    prepare_dir()?;
    // A socket left by an instance that did not quit cleanly; nobody listens
    // on it, since only one instance with this application id runs on a
    // session bus.
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_socket() => {
            if std::os::unix::net::UnixStream::connect(&path).is_ok() {
                return Err(format!("another program listens on {}", path.display()));
            }
            std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?
        }
        Ok(_) => return Err(format!("{} is not a socket", path.display())),
        Err(_) => (),
    }

    let service = gio::SocketService::new();
    let address = gio::UnixSocketAddress::new(&path);
    service
        .add_address(
            &address,
            gio::SocketType::Stream,
            gio::SocketProtocol::Default,
            None::<&glib::Object>,
        )
        .map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("{}: {e}", path.display()))?;

    service.connect_incoming(|_, connection, _| {
        utils::spawn(handle(connection.clone()));
        false
    });
    service.start();
    state.service.replace(Some(service));
    Ok(())
}

/// Stops serving as the application quits: the clients see the end of the
/// connection and the socket is gone at once, instead of when the process
/// is, so that their bridges start Paper Plane again rather than talk to
/// one that is quitting.
pub(crate) fn shutdown() {
    stop(&state());
}

fn stop(state: &Rc<State>) {
    if let Some(service) = state.service.take() {
        service.stop();
        service.close();
        let _ = std::fs::remove_file(super::socket_path());
        log::info!("mcp: stopped");
    }
    let connections: Vec<_> = state
        .connections
        .borrow()
        .values()
        .map(|c| c.stream.clone())
        .collect();
    for stream in connections {
        disconnect(&stream);
    }
}

fn close_revoked(clients: &[auth::Client]) {
    let revoked: Vec<_> = state()
        .connections
        .borrow()
        .values()
        .filter(|c| {
            !clients
                .iter()
                .any(|client| client.token_hash == c.client.token_hash)
        })
        .map(|c| (c.client.name.clone(), c.stream.clone()))
        .collect();
    for (name, stream) in revoked {
        log::info!("mcp: closing the connection of the removed client {name:?}");
        disconnect(&stream);
    }
}

impl State {
    fn is_rate_limited(&self) -> bool {
        let mut failures = self.failures.borrow_mut();
        while failures
            .front()
            .is_some_and(|time| time.elapsed() > FAILURE_WINDOW)
        {
            failures.pop_front();
        }
        failures.len() >= MAX_FAILURES
    }

    fn add_failure(&self) {
        self.failures.borrow_mut().push_back(Instant::now());
    }
}

/// Quits Paper Plane started for MCP clients when none is left for a while
/// and its window was not opened.
pub(crate) fn schedule_idle_quit() {
    let state = state();
    let generation = state.idle_generation.get() + 1;
    state.idle_generation.set(generation);
    glib::timeout_add_local_once(idle_quit(), move || {
        let state = self::state();
        if state.idle_generation.get() != generation
            || state.pending.get() > 0
            || !state.connections.borrow().is_empty()
        {
            return;
        }
        if let Some(app) = application() {
            if app.is_mcp_only() {
                log::info!("mcp: no clients left, quitting");
                app.quit_mcp_only();
            }
        }
    });
}

async fn write_line(output: &gio::OutputStream, line: String) -> Result<(), glib::Error> {
    output
        .write_all_future(line.into_bytes(), glib::Priority::DEFAULT)
        .await
        .map(|_| ())
        .map_err(|(_, e)| e)
}

async fn refuse(stream: &gio::SocketConnection, reason: &str) {
    let _ = write_line(&stream.output_stream(), format!("ERROR {reason}\n")).await;
    let _ = stream.close_future(glib::Priority::DEFAULT).await;
}

/// The user id and the process id of the peer, from the kernel.
fn peer(stream: &gio::SocketConnection) -> Option<(u32, Option<i32>)> {
    let credentials = stream.socket().credentials().ok()?;
    let uid = credentials.unix_user().ok()?;
    Some((uid, credentials.unix_pid().ok()))
}

async fn handle(stream: gio::SocketConnection) {
    let state = state();
    let pending = Pending::new(&state);

    // SAFETY: getuid() cannot fail.
    let own_uid = unsafe { libc::getuid() };
    let pid = match peer(&stream) {
        Some((uid, pid)) if uid == own_uid => pid,
        other => {
            log::warn!("mcp: refused a connection of another user ({other:?})");
            let _ = stream.close(gio::Cancellable::NONE);
            return;
        }
    };

    let mut reader = LineReader::new(stream.input_stream());
    let line = {
        let handshake = futures::future::select(
            Box::pin(reader.next_line(MAX_HANDSHAKE)),
            Box::pin(glib::timeout_future(HANDSHAKE_TIMEOUT)),
        )
        .await;
        match handshake {
            Either::Left((Ok(Some(line)), _)) => Some(line),
            _ => None,
        }
    };
    let Some(line) = line else {
        let _ = stream.close(gio::Cancellable::NONE);
        return;
    };

    if state.is_rate_limited() {
        log::warn!("mcp: too many wrong tokens, refusing connections for a while");
        refuse(&stream, "too many failed attempts, try again later").await;
        return;
    }
    let clients = auth::clients(&super::settings());
    let client = auth::parse_handshake(&line)
        .and_then(|token| auth::find_client(&clients, token))
        .cloned();
    let Some(client) = client else {
        state.add_failure();
        log::warn!("mcp: refused a connection with an unknown token (pid {pid:?})");
        glib::timeout_future(FAILURE_DELAY).await;
        refuse(
            &stream,
            "unknown token: add this client in Paper Plane, Preferences → MCP Server",
        )
        .await;
        return;
    };
    if Mode::current() == Mode::Off {
        refuse(&stream, "the MCP server is turned off in Paper Plane").await;
        return;
    }

    let output = stream.output_stream();
    if write_line(&output, "OK\n".to_owned()).await.is_err() {
        return;
    }
    log::info!("mcp: {:?} connected (pid {pid:?})", client.name);

    let (outgoing, incoming) = async_channel::bounded::<String>(64);
    let id = state.next_id.get();
    state.next_id.set(id + 1);
    state.connections.borrow_mut().insert(
        id,
        Connection {
            client: client.clone(),
            stream: stream.clone(),
            outgoing: outgoing.clone(),
        },
    );
    drop(pending);
    notify_listeners();

    // Answers go out in the order they are ready.
    utils::spawn(async move {
        while let Ok(mut line) = incoming.recv().await {
            line.push('\n');
            if write_line(&output, line).await.is_err() {
                break;
            }
        }
    });

    let session = Rc::new(protocol::Session::new(client.name.clone(), outgoing));
    loop {
        match reader.next_line(MAX_MESSAGE).await {
            Ok(Some(line)) => protocol::dispatch(&session, line),
            Ok(None) => break,
            Err(e) => {
                log::info!("mcp: closing the connection of {:?}: {e}", client.name);
                break;
            }
        }
    }

    state.connections.borrow_mut().remove(&id);
    session.close();
    let _ = stream.close_future(glib::Priority::DEFAULT).await;
    log::info!("mcp: {:?} disconnected", client.name);
    notify_listeners();
    if state.connections.borrow().is_empty() {
        schedule_idle_quit();
    }
}

/// Reads lines of at most a given length from a stream.
pub(super) struct LineReader {
    input: gio::InputStream,
    buffer: Vec<u8>,
}

impl LineReader {
    pub(super) fn new(input: impl IsA<gio::InputStream>) -> Self {
        Self {
            input: input.upcast(),
            buffer: Vec::new(),
        }
    }

    /// The next line without its end, or None at the end of the stream.
    pub(super) async fn next_line(&mut self, max: usize) -> Result<Option<String>, String> {
        let mut searched = 0;
        loop {
            if let Some(pos) = self.buffer[searched..].iter().position(|b| *b == b'\n') {
                let mut line: Vec<u8> = self.buffer.drain(..=searched + pos).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return String::from_utf8(line)
                    .map(Some)
                    .map_err(|_| "the line is not UTF-8".to_owned());
            }
            searched = self.buffer.len();
            if self.buffer.len() > max {
                return Err(format!("a line is longer than {max} bytes"));
            }
            let chunk = vec![0u8; 16 * 1024];
            match self.input.read_future(chunk, glib::Priority::DEFAULT).await {
                Ok((_, 0)) => return Ok(None),
                Ok((chunk, n)) => self.buffer.extend_from_slice(&chunk[..n]),
                Err((_, e)) => return Err(e.to_string()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader(data: &'static [u8]) -> LineReader {
        LineReader::new(gio::MemoryInputStream::from_bytes(
            &glib::Bytes::from_static(data),
        ))
    }

    #[test]
    fn lines_are_split_at_their_ends() {
        glib::MainContext::new().block_on(async {
            let mut lines = reader(b"one\r\ntwo\n{\"id\":137}\npartial");
            assert_eq!(lines.next_line(100).await.unwrap().unwrap(), "one");
            assert_eq!(lines.next_line(100).await.unwrap().unwrap(), "two");
            assert_eq!(lines.next_line(100).await.unwrap().unwrap(), "{\"id\":137}");
            // A line without its end is not a message.
            assert_eq!(lines.next_line(100).await.unwrap(), None);
        });
    }

    #[test]
    fn long_lines_end_the_connection() {
        glib::MainContext::new().block_on(async {
            let mut lines = reader(&[b'a'; 4096]);
            assert!(lines.next_line(137).await.is_err());
        });
    }

    #[test]
    fn wrong_tokens_are_rate_limited() {
        let state = State::default();
        for _ in 0..MAX_FAILURES - 1 {
            state.add_failure();
        }
        assert!(!state.is_rate_limited());
        state.add_failure();
        assert!(state.is_rate_limited());
    }
}
