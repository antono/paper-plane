//! `paper-plane --mcp`: the bridge an MCP client runs, between its stdio and
//! the socket of Paper Plane.
//!
//! TDLib locks the database of an account, so only one process can use it:
//! the bridge never opens it. When Paper Plane runs, with or without its
//! window, the bridge connects to it. When it does not, the bridge starts
//! it without a window (`--headless`) and waits for the socket. Opening
//! Paper Plane later shows the window of that same process, and the MCP
//! session goes on.

use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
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
        Err(message) => {
            eprintln!("paper-plane --mcp: {message}");
            answer_with_error(&message);
            1
        }
    };
    let _ = std::io::stdout().flush();
    code
}

fn bridge() -> Result<(), String> {
    let token = std::env::var(super::TOKEN_ENV)
        .ok()
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            format!(
                "{} is not set: add this client in Paper Plane, Preferences → MCP Server, and put its token into the configuration of the client",
                super::TOKEN_ENV
            )
        })?;

    let stream = connect()?;
    handshake(&stream, &token)?;

    let mut to_app = stream.try_clone().map_err(|e| format!("socket: {e}"))?;
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut to_app);
        // The client is gone: let Paper Plane know.
        let _ = to_app.shutdown(std::net::Shutdown::Write);
    });

    let mut from_app = stream;
    let mut stdout = std::io::stdout().lock();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match from_app.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                stdout
                    .write_all(&buffer[..n])
                    .and_then(|_| stdout.flush())
                    .map_err(|e| format!("stdout: {e}"))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("socket: {e}")),
        }
    }
    Ok(())
}

/// The mode in the settings, when the schema is installed.
fn configured_mode() -> Option<Mode> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(config::APP_ID, true)?;
    Some(Mode::from_setting(
        &gio::Settings::new(config::APP_ID).string("mcp-mode"),
    ))
}

fn connect() -> Result<UnixStream, String> {
    let path = super::socket_path();
    if let Ok(stream) = UnixStream::connect(&path) {
        return Ok(stream);
    }
    if configured_mode() == Some(Mode::Off) {
        return Err(
            "the MCP server is turned off: turn it on in Paper Plane, Preferences → MCP Server"
                .to_owned(),
        );
    }

    start_headless()?;
    let started = Instant::now();
    while started.elapsed() < START_TIMEOUT {
        std::thread::sleep(POLL);
        if let Ok(stream) = UnixStream::connect(&path) {
            return Ok(stream);
        }
    }
    Err(format!(
        "Paper Plane did not open {} in time",
        path.display()
    ))
}

/// Starts Paper Plane without a window, in a session of its own, so that it
/// outlives this bridge and does not hold the stdio of the client.
fn start_headless() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find the program: {e}"))?;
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
        .map(|_| ())
        .map_err(|e| format!("cannot start Paper Plane: {e}"))
}

fn handshake(stream: &UnixStream, token: &str) -> Result<(), String> {
    let mut writer = stream;
    writer
        .write_all(format!("{} {token}\n", auth::HANDSHAKE).as_bytes())
        .map_err(|e| format!("socket: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| format!("socket: {e}"))?;
    // One byte at a time, so that nothing after the answer is read here.
    let mut reply = Vec::new();
    let mut byte = [0u8; 1];
    let mut reader = stream;
    while reply.len() < 512 {
        match reader.read(&mut byte) {
            Ok(0) => break,
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => reply.push(byte[0]),
            Err(e) => return Err(format!("no answer from Paper Plane: {e}")),
        }
    }
    stream
        .set_read_timeout(None)
        .map_err(|e| format!("socket: {e}"))?;
    let reply = String::from_utf8_lossy(&reply);
    match reply.strip_prefix("ERROR ") {
        _ if reply == "OK" => Ok(()),
        Some(reason) => Err(format!("Paper Plane refused the connection: {reason}")),
        None => Err("Paper Plane refused the connection".to_owned()),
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
