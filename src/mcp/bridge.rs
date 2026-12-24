//! `paper-plane --mcp`: the bridge an MCP client runs, between its stdio and
//! the socket of Paper Plane.
//!
//! TDLib locks the database of an account, so only one process can use it:
//! the bridge never opens it. When Paper Plane runs, with or without its
//! window, the bridge connects to it. When it does not, the bridge starts
//! it without a window (`--headless`) and waits for the socket. Opening
//! Paper Plane later shows the window of that same process, and the MCP
//! session goes on.
//!
//! When Paper Plane quits while the client stays, the requests it was
//! answering get an error and the bridge starts it again without a window,
//! sending the `initialize` of the client again: the client keeps its
//! session, and its next requests are answered. Only a refusal (the client
//! was removed, the server turned off) ends the bridge.

use std::collections::HashSet;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use super::auth;
use super::Mode;
use crate::config;

/// How long Paper Plane may take to start and open the socket.
const START_TIMEOUT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(200);

/// Runs the bridge and returns the exit code.
pub(crate) fn run() -> i32 {
    let code = match bridge() {
        Ok(()) => 0,
        Err(End::BeforeSession(message)) => {
            eprintln!("paper-plane --mcp: {message}");
            answer_with_error(&message);
            1
        }
        // The client already talks to Paper Plane, and was answered.
        Err(End::Lost(message)) => {
            eprintln!("paper-plane --mcp: {message}");
            1
        }
    };
    let _ = std::io::stdout().flush();
    code
}

/// Why the bridge stopped before its client did.
#[derive(Debug)]
enum End {
    /// No connection to Paper Plane was ever made.
    BeforeSession(String),
    /// The connection was lost and cannot be made again.
    Lost(String),
}

/// Why connecting failed: worth trying again later, or not.
#[derive(Debug)]
struct ConnectError {
    message: String,
    /// Paper Plane refused the client or the server is turned off: trying
    /// again would only get the same answer.
    is_final: bool,
}

impl ConnectError {
    fn retry(message: String) -> Self {
        Self {
            message,
            is_final: false,
        }
    }

    fn final_(message: String) -> Self {
        Self {
            message,
            is_final: true,
        }
    }
}

fn bridge() -> Result<(), End> {
    let token = std::env::var(super::TOKEN_ENV)
        .ok()
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            End::BeforeSession(format!(
                "{} is not set: add this client in Paper Plane, Preferences → MCP Server, and put its token into the configuration of the client",
                super::TOKEN_ENV
            ))
        })?;

    let open = move || -> Result<UnixStream, ConnectError> {
        let stream = connect()?;
        handshake(&stream, &token)?;
        Ok(stream)
    };
    let first = open().map_err(|e| End::BeforeSession(e.message))?;
    pump(
        std::io::stdin(),
        std::io::stdout(),
        first,
        open,
        RECONNECT_DELAYS,
    )
}

/// The pauses before the attempts to connect again after the connection was
/// lost; the last one repeats while the client stays.
const RECONNECT_DELAYS: &[Duration] = &[
    Duration::from_millis(300),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
];

/// The id of the `initialize` request the bridge sends again on a new
/// connection, whose answer it keeps for itself.
const REPLAY_ID: &str = "paper-plane-bridge-reconnect";

/// What the reader of the client and the reader of Paper Plane share.
#[derive(Default)]
struct Link {
    /// The connection the lines of the client go to; None while the bridge
    /// connects again.
    stream: Option<UnixStream>,
    /// Lines of the client that came while there was no connection.
    queue: Vec<String>,
    /// The `initialize` request and `notifications/initialized` of the
    /// client, sent again on a new connection.
    initialize: Option<String>,
    initialized: Option<String>,
}

/// The ids of the requests sent to Paper Plane and not answered yet, as
/// JSON text. Locked after [`Link`] when both are.
type Pending = Mutex<HashSet<String>>;

/// The method and the id of a JSON-RPC message, if it has them.
fn method_and_id(line: &str) -> (Option<String>, Option<serde_json::Value>) {
    let Ok(serde_json::Value::Object(mut object)) = serde_json::from_str(line) else {
        return (None, None);
    };
    let method = object
        .get("method")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    (method, object.remove("id"))
}

fn error_response(id: &serde_json::Value, message: &str) -> String {
    let response = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32000, "message": format!("Paper Plane: {message}") },
    });
    format!("{response}\n")
}

/// Sends `line` on `stream`, noting it in `pending` when it is a request.
/// A request that could not be written was not sent: it is not noted.
fn send(stream: &UnixStream, pending: &Pending, line: &str) -> std::io::Result<()> {
    let id = match method_and_id(line) {
        (Some(_), Some(id)) => Some(id.to_string()),
        _ => None,
    };
    if let Some(id) = &id {
        pending.lock().unwrap().insert(id.clone());
    }
    let result = (&*stream).write_all(line.as_bytes());
    if let (Err(_), Some(id)) = (&result, &id) {
        pending.lock().unwrap().remove(id);
    }
    result
}

/// Carries the lines of the client from `input` to Paper Plane and the
/// answers back to `output`. When Paper Plane closes the connection while
/// the client stays, such as when the user quits it, the requests that were
/// waiting for an answer get an error, the bridge connects again through
/// `open` (which starts Paper Plane without a window) and sends the
/// `initialize` of the client again; the client keeps its session.
fn pump<I, O, F>(
    input: I,
    mut output: O,
    first: UnixStream,
    mut open: F,
    delays: &[Duration],
) -> Result<(), End>
where
    I: Read + Send + 'static,
    O: Write,
    F: FnMut() -> Result<UnixStream, ConnectError>,
{
    let link = Arc::new(Mutex::new(Link {
        stream: Some(
            first
                .try_clone()
                .map_err(|e| End::Lost(format!("socket: {e}")))?,
        ),
        ..Link::default()
    }));
    let pending: Arc<Pending> = Arc::default();
    let input_closed = Arc::new(AtomicBool::new(false));

    {
        let link = link.clone();
        let pending = pending.clone();
        let input_closed = input_closed.clone();
        std::thread::spawn(move || {
            let mut input = BufReader::new(input);
            let mut line = String::new();
            loop {
                line.clear();
                match input.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if !line.ends_with('\n') {
                    line.push('\n');
                }
                let mut link = link.lock().unwrap();
                match method_and_id(&line).0.as_deref() {
                    Some("initialize") => link.initialize = Some(line.clone()),
                    Some("notifications/initialized") => link.initialized = Some(line.clone()),
                    _ => {}
                }
                // A write fails when Paper Plane is gone and the reader has
                // not noticed yet: the line waits for the next connection.
                let sent = link
                    .stream
                    .as_ref()
                    .is_some_and(|stream| send(stream, &pending, &line).is_ok());
                if !sent {
                    link.queue.push(line.clone());
                }
            }
            // The client is gone: let Paper Plane know.
            input_closed.store(true, Ordering::SeqCst);
            if let Some(stream) = &link.lock().unwrap().stream {
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });
    }

    let mut reader = BufReader::new(first);
    let mut line = String::new();
    loop {
        line.clear();
        let lost = match reader.read_line(&mut line) {
            Ok(0) => None,
            Ok(_) => {
                if let (None, Some(id)) = method_and_id(&line) {
                    pending.lock().unwrap().remove(&id.to_string());
                }
                write_out(&mut output, &line)?;
                continue;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => Some(e),
        };
        if input_closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let reason = lost.map_or_else(
            || "the connection to Paper Plane was closed".to_owned(),
            |e| format!("socket: {e}"),
        );
        eprintln!("paper-plane --mcp: {reason}, connecting again");

        // From now on the lines of the client wait in the queue, and the
        // requests sent on the lost connection will never be answered.
        let unanswered: Vec<String> = {
            let mut link = link.lock().unwrap();
            link.stream = None;
            pending.lock().unwrap().drain().collect()
        };
        for id in unanswered {
            if let Ok(id) = serde_json::from_str::<serde_json::Value>(&id) {
                write_out(
                    &mut output,
                    &error_response(
                        &id,
                        "it quit while answering; the request was not completed, try again",
                    ),
                )?;
            }
        }

        match reconnect(
            &link,
            &pending,
            &input_closed,
            &mut open,
            delays,
            &mut output,
        )? {
            Some(new_reader) => reader = new_reader,
            // The client left meanwhile.
            None => return Ok(()),
        }
    }
}

fn write_out(output: &mut impl Write, line: &str) -> Result<(), End> {
    output
        .write_all(line.as_bytes())
        .and_then(|_| output.flush())
        .map_err(|e| End::Lost(format!("stdout: {e}")))
}

/// Connects again until it works, the client leaves (None) or Paper Plane
/// refuses. Requests of the client that came meanwhile go to the new
/// connection, or are answered with the error when an attempt fails.
fn reconnect<O, F>(
    link: &Mutex<Link>,
    pending: &Pending,
    input_closed: &AtomicBool,
    open: &mut F,
    delays: &[Duration],
    output: &mut O,
) -> Result<Option<BufReader<UnixStream>>, End>
where
    O: Write,
    F: FnMut() -> Result<UnixStream, ConnectError>,
{
    let mut attempt = 0;
    loop {
        let delay = delays
            .get(attempt)
            .or(delays.last())
            .copied()
            .unwrap_or_default();
        attempt += 1;
        std::thread::sleep(delay);
        if input_closed.load(Ordering::SeqCst) {
            return Ok(None);
        }

        let (initialize, initialized) = {
            let link = link.lock().unwrap();
            (link.initialize.clone(), link.initialized.clone())
        };
        let result = open().and_then(|stream| {
            let reader = replay(
                &stream,
                initialize.as_deref(),
                initialized.as_deref(),
                output,
            )?;
            Ok((stream, reader))
        });
        let error = match result {
            Ok((stream, reader)) => {
                let mut link = link.lock().unwrap();
                let queue = std::mem::take(&mut link.queue);
                for line in &queue {
                    let _ = send(&stream, pending, line);
                }
                if input_closed.load(Ordering::SeqCst) {
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                }
                link.stream = Some(stream);
                eprintln!("paper-plane --mcp: connected again");
                return Ok(Some(reader));
            }
            Err(error) => error,
        };

        eprintln!("paper-plane --mcp: {}", error.message);
        // Who asked meanwhile learns why nothing happens.
        let queue = std::mem::take(&mut link.lock().unwrap().queue);
        for line in queue {
            if let (Some(_), Some(id)) = method_and_id(&line) {
                write_out(output, &error_response(&id, &error.message))?;
            }
        }
        if error.is_final {
            return Err(End::Lost(error.message));
        }
    }
}

/// Sends the `initialize` of the client again on a new connection and waits
/// for its answer, which the client already had. Lines of Paper Plane before
/// it, notifications, go to the client.
fn replay<O: Write>(
    stream: &UnixStream,
    initialize: Option<&str>,
    initialized: Option<&str>,
    output: &mut O,
) -> Result<BufReader<UnixStream>, ConnectError> {
    let socket_error = |e: std::io::Error| ConnectError::retry(format!("socket: {e}"));
    let reader = stream.try_clone().map_err(socket_error)?;
    let mut reader = BufReader::new(reader);
    let Some(initialize) = initialize else {
        return Ok(reader);
    };
    let Ok(serde_json::Value::Object(mut request)) = serde_json::from_str(initialize) else {
        return Ok(reader);
    };
    request.insert("id".to_owned(), REPLAY_ID.into());
    let mut writer = stream;
    writer
        .write_all(format!("{}\n", serde_json::Value::Object(request)).as_bytes())
        .map_err(socket_error)?;

    stream
        .set_read_timeout(Some(START_TIMEOUT))
        .map_err(socket_error)?;
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => {
                return Err(ConnectError::retry(
                    "Paper Plane closed the connection again".to_owned(),
                ))
            }
            Ok(_) => {}
            Err(e) => return Err(socket_error(e)),
        }
        match method_and_id(&line) {
            (None, Some(id)) if id == REPLAY_ID => break,
            _ => {
                output
                    .write_all(line.as_bytes())
                    .and_then(|_| output.flush())
                    .map_err(|e| ConnectError::final_(format!("stdout: {e}")))?;
            }
        }
    }
    stream.set_read_timeout(None).map_err(socket_error)?;

    if let Some(initialized) = initialized {
        writer
            .write_all(initialized.as_bytes())
            .map_err(socket_error)?;
    }
    Ok(reader)
}
/// The mode in the settings, when the schema is installed.
fn configured_mode() -> Option<Mode> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(config::APP_ID, true)?;
    Some(Mode::from_setting(
        &gio::Settings::new(config::APP_ID).string("mcp-mode"),
    ))
}

fn connect() -> Result<UnixStream, ConnectError> {
    let path = super::socket_path();
    if let Ok(stream) = UnixStream::connect(&path) {
        return Ok(stream);
    }
    if configured_mode() == Some(Mode::Off) {
        return Err(ConnectError::final_(
            "the MCP server is turned off: turn it on in Paper Plane, Preferences → MCP Server"
                .to_owned(),
        ));
    }

    let mut child = start_headless()?;
    let started = Instant::now();
    while started.elapsed() < START_TIMEOUT {
        std::thread::sleep(POLL);
        if let Ok(stream) = UnixStream::connect(&path) {
            return Ok(stream);
        }
        // It found Paper Plane still on the bus and left: the one that was
        // quitting a moment ago. Start it again once that one is gone.
        if matches!(child.try_wait(), Ok(Some(_))) {
            std::thread::sleep(Duration::from_secs(1));
            if UnixStream::connect(&path).is_err() {
                child = start_headless()?;
            }
        }
    }
    Err(ConnectError::retry(format!(
        "Paper Plane did not open {} in time",
        path.display()
    )))
}

/// Starts Paper Plane without a window, in a session of its own, so that it
/// outlives this bridge and does not hold the stdio of the client.
fn start_headless() -> Result<std::process::Child, ConnectError> {
    let exe = std::env::current_exe()
        .map_err(|e| ConnectError::final_(format!("cannot find the program: {e}")))?;
    // Its log, since it has no terminal: replaced at every start.
    let log = std::fs::create_dir_all(glib::user_cache_dir().join("paper-plane"))
        .and_then(|_| {
            std::fs::File::create(
                glib::user_cache_dir()
                    .join("paper-plane")
                    .join("mcp-headless.log"),
            )
        })
        .map(std::process::Stdio::from)
        .unwrap_or_else(|_| std::process::Stdio::null());
    let mut command = std::process::Command::new(exe);
    command
        .arg("--headless")
        // The token is for this bridge only.
        .env_remove(super::TOKEN_ENV)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log);
    // SAFETY: setsid() is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command
        .spawn()
        .map_err(|e| ConnectError::retry(format!("cannot start Paper Plane: {e}")))
}

fn handshake(stream: &UnixStream, token: &str) -> Result<(), ConnectError> {
    let socket_error = |e: std::io::Error| ConnectError::retry(format!("socket: {e}"));
    let mut writer = stream;
    writer
        .write_all(format!("{} {token}\n", auth::HANDSHAKE).as_bytes())
        .map_err(socket_error)?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(socket_error)?;
    // One byte at a time, so that nothing after the answer is read here.
    let mut reply = Vec::new();
    let mut byte = [0u8; 1];
    let mut reader = stream;
    while reply.len() < 512 {
        match reader.read(&mut byte) {
            Ok(0) => break,
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => reply.push(byte[0]),
            Err(e) => {
                return Err(ConnectError::retry(format!(
                    "no answer from Paper Plane: {e}"
                )))
            }
        }
    }
    stream.set_read_timeout(None).map_err(socket_error)?;
    let reply = String::from_utf8_lossy(&reply);
    match reply.strip_prefix("ERROR ") {
        _ if reply == "OK" => Ok(()),
        Some(reason) => Err(ConnectError::final_(format!(
            "Paper Plane refused the connection: {reason}"
        ))),
        // Closed before answering, such as while it quits.
        None => Err(ConnectError::retry(
            "Paper Plane refused the connection".to_owned(),
        )),
    }
}

/// Answers the first request of the client with the error, so that it shows
/// the reason instead of only a closed connection. Gives up after a while if
/// nothing comes, such as when run from a terminal.
fn answer_with_error(message: &str) {
    let message = message.to_owned();
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        write_error_response(&message);
        let _ = done.send(());
    });
    let _ = wait.recv_timeout(Duration::from_secs(10));
}

fn write_error_response(message: &str) {
    let mut line = String::new();
    let stdin = std::io::stdin();
    if BufReader::new(stdin.lock()).read_line(&mut line).is_err() {
        return;
    }
    let Ok(request) = serde_json::from_str::<serde_json::Value>(&line) else {
        return;
    };
    let Some(id) = request.get("id") else {
        return;
    };
    let response = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32000, "message": format!("Paper Plane: {message}") },
    });
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{response}");
    let _ = stdout.flush();
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use serde_json::json;
    use serde_json::Value;

    use super::*;

    /// A Paper Plane on the other end of `stream`: answers every request
    /// with its `name`, except that it closes the connection without an
    /// answer at the first request of the method `quit_on`. Sends the lines
    /// it got to `seen`.
    fn serve(
        stream: UnixStream,
        name: &'static str,
        quit_on: Option<&'static str>,
        seen: mpsc::Sender<Value>,
    ) {
        std::thread::spawn(move || {
            let mut writer = stream.try_clone().unwrap();
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let message: Value = serde_json::from_str(&line).unwrap();
                let _ = seen.send(message.clone());
                let (Some(method), Some(id)) = (message.get("method"), message.get("id")) else {
                    continue;
                };
                if quit_on.is_some_and(|quit_on| method == quit_on) {
                    return;
                }
                let answer = json!({"jsonrpc": "2.0", "id": id, "result": {"server": name}});
                writeln!(writer, "{answer}").unwrap();
            }
        });
    }

    struct Client {
        input: UnixStream,
        output: BufReader<UnixStream>,
        bridge: std::thread::JoinHandle<Result<(), End>>,
    }

    impl Client {
        fn start(
            first: UnixStream,
            open: impl FnMut() -> Result<UnixStream, ConnectError> + Send + 'static,
        ) -> Self {
            let (input, bridge_input) = UnixStream::pair().unwrap();
            let (bridge_output, output) = UnixStream::pair().unwrap();
            output
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let bridge = std::thread::spawn(move || {
                pump(bridge_input, bridge_output, first, open, &[Duration::ZERO])
            });
            Self {
                input,
                output: BufReader::new(output),
                bridge,
            }
        }

        fn send(&mut self, message: Value) {
            writeln!(self.input, "{message}").unwrap();
        }

        fn read(&mut self) -> Value {
            let mut line = String::new();
            self.output.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        }

        fn request(&mut self, id: u64, method: &str) -> Value {
            self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": {}}));
            let answer = self.read();
            assert_eq!(answer["id"], id, "{answer}");
            answer
        }

        fn initialize(&mut self) {
            self.request(1, "initialize");
            self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        }

        fn close(self) -> Result<(), End> {
            drop(self.input);
            self.bridge.join().unwrap()
        }
    }

    #[test]
    fn the_session_goes_on_after_paper_plane_quits() {
        let (first, app) = UnixStream::pair().unwrap();
        let (seen_first, _) = mpsc::channel();
        serve(app, "gui", Some("tools/call"), seen_first);
        let (seen, seen_by_next) = mpsc::channel();
        let open = move || {
            let (stream, app) = UnixStream::pair().unwrap();
            serve(app, "headless", None, seen.clone());
            Ok(stream)
        };

        let mut client = Client::start(first, open);
        client.initialize();
        assert_eq!(client.request(2, "tools/list")["result"]["server"], "gui");

        // Paper Plane quits while it answers: that request fails...
        let lost = client.request(3, "tools/call");
        assert!(
            lost["error"]["message"].as_str().unwrap().contains("quit"),
            "{lost}"
        );
        // ...the next ones go to the one started without a window.
        assert_eq!(
            client.request(4, "tools/call")["result"]["server"],
            "headless"
        );
        assert_eq!(
            client.request(5, "tools/list")["result"]["server"],
            "headless"
        );

        // It got the initialize of the client again first, whose answer the
        // client did not see a second time.
        let first_seen = seen_by_next.recv().unwrap();
        assert_eq!(first_seen["method"], "initialize");
        assert_eq!(first_seen["id"], REPLAY_ID);
        assert_eq!(
            seen_by_next.recv().unwrap()["method"],
            "notifications/initialized"
        );
        assert_eq!(seen_by_next.recv().unwrap()["id"], 4);

        assert!(client.close().is_ok());
    }

    #[test]
    fn a_refusal_ends_the_bridge() {
        let (first, app) = UnixStream::pair().unwrap();
        let (seen, _) = mpsc::channel();
        serve(app, "gui", Some("tools/call"), seen);
        let open = || Err(ConnectError::final_("unknown token".to_owned()));

        let mut client = Client::start(first, open);
        client.initialize();
        client.request(2, "tools/call");
        match client.bridge.join().unwrap() {
            Err(End::Lost(message)) => assert!(message.contains("unknown token"), "{message}"),
            other => panic!("the bridge went on: {other:?}"),
        }
    }

    #[test]
    fn it_tries_again_until_paper_plane_answers() {
        let (first, app) = UnixStream::pair().unwrap();
        let (seen, _) = mpsc::channel();
        serve(app, "gui", Some("tools/call"), seen.clone());
        let mut attempts = 0;
        let open = move || {
            attempts += 1;
            if attempts < 3 {
                return Err(ConnectError::retry("not yet".to_owned()));
            }
            let (stream, app) = UnixStream::pair().unwrap();
            serve(app, "headless", None, seen.clone());
            Ok(stream)
        };

        let mut client = Client::start(first, open);
        client.initialize();
        assert!(client.request(2, "tools/call").get("error").is_some());
        // Asked again until it works; a request that came during a failed
        // attempt is told why.
        let answer = loop {
            let answer = client.request(3, "tools/call");
            if answer.get("result").is_some() {
                break answer;
            }
        };
        assert_eq!(answer["result"]["server"], "headless");
        assert!(client.close().is_ok());
    }

    #[test]
    fn requests_and_answers_are_told_apart() {
        let (method, id) = method_and_id(r#"{"jsonrpc":"2.0","id":137,"method":"ping"}"#);
        assert_eq!((method.as_deref(), id), (Some("ping"), Some(json!(137))));
        let (method, id) = method_and_id(r#"{"jsonrpc":"2.0","id":"a","result":{}}"#);
        assert_eq!((method, id), (None, Some(json!("a"))));
        assert_eq!(method_and_id("not json"), (None, None));
    }
}
