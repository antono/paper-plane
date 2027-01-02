#!/usr/bin/env python3
"""End-to-end tests of Paper Plane against the fake TDLib.

Runs the Devel build of the application with libtdjson replaced by
tests/e2e/fake-tdjson (through LD_LIBRARY_PATH), drives it through the
automation actions (src/automation.rs) over D-Bus and checks both what the
UI shows (state.txt, chats.txt, screenshots) and what the application asked
"TDLib" for (the request log of the fake).

It needs a display and a session bus, so run it through run.sh, or as

    dbus-run-session -- xvfb-run -a -s "-screen 0 1280x800x24" python3 tests/e2e/run.py \
        --app PREFIX/bin/paper-plane --fake-lib PATH/libtdjson.so [--artifacts DIR]
"""

import argparse
import base64
import json
import os
import pathlib
import hashlib
import re
import selectors
import shutil
import signal
import subprocess
import sys
import tempfile
import time

APP_ID = "app.drey.PaperPlane.Devel"
OBJECT_PATH = "/app/drey/PaperPlane/Devel"
SCENARIOS = pathlib.Path(__file__).resolve().parent / "scenarios"
# Criticals of any library, and warnings of GTK, libadwaita and GObject (a
# deprecated resource, a wrong property), fail a test. Warnings of GDK are
# about the test display and the portals of the test session.
GLIB_PROBLEMS = re.compile(r"[\w-]+-CRITICAL \*\*|\b(Gtk|Adwaita|GLib-GObject)-WARNING \*\*")
# Warnings that GTK itself logs now and then under Xvfb, on a slow runner,
# whatever the test does: they come and go between runs of the same build on
# the same packages, and they are not about the code of the application.
GTK_NOISE = re.compile(
    r"GtkText - did not receive a focus-out event"
    r"|Allocating size to AdwClampScrollable 0x[0-9a-f]+ without calling gtk_widget_measure\(\)"
)


class Failure(Exception):
    pass


class App:
    """A running instance of the application with a fresh profile."""

    def __init__(self, args, scenario, name):
        self.args = args
        self.name = name
        self.root = pathlib.Path(tempfile.mkdtemp(prefix=f"pp-e2e-{name}-"))
        self.out = self.root / "automation"
        self.request_log = self.root / "requests.jsonl"
        # The dynamic loader looks the library up by the file name the
        # application was linked with, libtdjson.so.<TDLib version>.
        lib_dir = self.root / "lib"
        lib_dir.mkdir()
        shutil.copy(args.fake_lib, lib_dir / f"libtdjson.so.{args.tdlib_version}")
        env = dict(os.environ)
        for var, sub in [
            ("HOME", "home"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_CACHE_HOME", "cache"),
        ]:
            (self.root / sub).mkdir()
            env[var] = str(self.root / sub)
        env.update(
            {
                "PAPER_PLANE_AUTOMATION_DIR": str(self.out),
                "FAKE_TDJSON_SCENARIO": str(scenario),
                "FAKE_TDJSON_LOG": str(self.request_log),
                "FAKE_TDJSON_FILES": str(self.root / "files"),
                "LD_LIBRARY_PATH": os.pathsep.join(
                    filter(None, [str(lib_dir), env.get("LD_LIBRARY_PATH")])
                ),
                "GSETTINGS_BACKEND": "memory",
                "GTK_A11Y": "none",
                "RUST_BACKTRACE": "1",
                "RUST_LOG": env.get("RUST_LOG", "warn"),
            }
        )
        # A Devel build installed into a prefix finds its compiled schema
        # there. The gsettings tool of the tests needs it too: Nix moves it
        # to share/gsettings-schemas/<name>/ and only the wrapper of the
        # app knows the way.
        prefix = pathlib.Path(args.app).resolve().parent.parent
        for schemas in [
            prefix / "share/glib-2.0/schemas",
            *sorted(prefix.glob("share/gsettings-schemas/*/glib-2.0/schemas")),
        ]:
            if (schemas / "gschemas.compiled").exists():
                env.setdefault("GSETTINGS_SCHEMA_DIR", str(schemas))
                break
        self.env = env
        self.stderr_path = self.root / "app.log"
        self.stderr = open(self.stderr_path, "w")
        self.process = subprocess.Popen(
            [args.app], env=env, stdout=self.stderr, stderr=subprocess.STDOUT
        )

    def restart(self, scenario):
        """Starts the application again with the same profile, after it
        quit, with TDLib playing `scenario` (what the server has by then)."""
        if self.process.poll() is None:
            raise Failure("the application is still running")
        self.env["FAKE_TDJSON_SCENARIO"] = str(scenario)
        self.stderr.write("\n=== restart\n")
        self.stderr.flush()
        self.process = subprocess.Popen(
            [self.args.app], env=self.env, stdout=self.stderr, stderr=subprocess.STDOUT
        )

    # --- driving -----------------------------------------------------------

    def action(self, name, parameter=None):
        params = "[]" if parameter is None else f"[<{parameter}>]"
        result = subprocess.run(
            [
                "gdbus", "call", "--session", "--dest", APP_ID,
                "--object-path", OBJECT_PATH,
                "--method", "org.gtk.Actions.Activate", name, params, "{}",
            ],
            capture_output=True,
            text=True,
            timeout=60,
        )
        if result.returncode != 0:
            raise Failure(f"activating {name} failed: {result.stderr.strip()}")

    def hotkey(self, keys):
        """Runs a key through the hotkeys of the focused widget and of its
        ancestors. Nothing has the focus for some frames after a chat opened,
        and the key would then be lost: waits for the focus first."""
        self.wait_for(
            f"the focus before {keys}", lambda: self.state().get("focus", [""])[0]
        )
        self.action("auto-hotkey", f"'{keys}'")

    def wait_for(self, what, check, timeout=20):
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            self.assert_alive()
            try:
                last = check()
                if last:
                    return last
            except (Failure, FileNotFoundError):
                pass
            time.sleep(0.2)
        raise Failure(f"timed out waiting for {what} (last: {last!r})")

    def artifact(self, name):
        return (self.out / name).read_text()

    def state(self):
        """Refreshes and parses state.txt."""
        path = self.out / "state.txt"
        path.unlink(missing_ok=True)
        self.action("auto-state")
        text = self.wait_for("state.txt", lambda: path.exists() and path.read_text(), 5)
        state = {
            "messages": [], "reactions": {}, "can-edit": {}, "reply": [], "animations": {},
            "archive": {}, "gifs": {}, "polls": {}, "voices": {},
        }
        for line in text.splitlines():
            fields = line.split("\t")
            if fields[0] == "message":
                state["messages"].append((int(fields[1]), fields[2]))
            elif fields[0] in ("reactions", "can-edit"):
                state[fields[0]][int(fields[1])] = fields[2]
            elif fields[0] == "animation":
                state["animations"][int(fields[1])] = fields[2]
            elif fields[0] == "photo":
                state.setdefault("photo-width", {})[int(fields[1])] = int(fields[2])
            elif fields[0] == "gif":
                state["gifs"][int(fields[1])] = fields[2]
                state.setdefault("gif-visibility", {})[int(fields[1])] = fields[3]
                state.setdefault("gif-shown", {})[int(fields[1])] = fields[4]
                state.setdefault("gif-preview-width", {})[int(fields[1])] = int(fields[5])
            elif fields[0] == "voice":
                # the transcript button and the text below the voice note
                state["voices"][int(fields[1])] = (fields[2], fields[3])
            elif fields[0] == "poll":
                # kind, footer, mode and the options as <text>:<percentage>:<marks>
                state["polls"][int(fields[1])] = tuple(fields[2:6])
            elif fields[0] == "archive":
                state["archive"][int(fields[1])] = (fields[2], fields[3])
            elif fields[0] == "reply":
                state["reply"].append(fields[1])
            elif fields[0] == "search":
                state.setdefault("search-results", []).append(fields[1])
            elif fields[0] == "chat-search-result":
                state.setdefault("chat-search-results", []).append((int(fields[1]), *fields[2:]))
            elif fields[0] == "contact":
                state.setdefault("contacts", []).append(fields[1])
            elif fields[0] == "member":
                state.setdefault("members", []).append(fields[1:])
            else:
                state[fields[0]] = fields[1:]
        return state

    def screenshot(self, name):
        """Renders the window to <name>.png; retried, since a window that
        has not drawn a frame yet renders nothing."""
        path = self.out / f"{name}.png"

        def take():
            self.action("auto-screenshot", f"'{name}'")
            time.sleep(0.3)
            return path.exists() and path.read_bytes()

        return self.wait_for(f"the screenshot {name}", take)

    def assert_all_requests_supported(self):
        """Every request was handled by the fake, so the test exercised the
        normal path and not error handling by accident."""
        unsupported = sorted({r["request"]["@type"] for r in self.requests() if r.get("unsupported")})
        if unsupported:
            raise Failure(f"the fake does not implement {', '.join(unsupported)}")

    def requests(self, type_=None):
        if not self.request_log.exists():
            return []
        lines = []
        for line in self.request_log.read_text().splitlines():
            try:
                lines.append(json.loads(line))
            except json.JSONDecodeError:
                pass  # the fake is still writing this line
        return [l for l in lines if type_ is None or l["request"].get("@type") == type_]

    # --- lifecycle ---------------------------------------------------------

    def assert_alive(self):
        if self.process.poll() is not None:
            raise Failure(f"the application exited with {self.process.returncode}")

    def wait_until_logged_in(self):
        # The D-Bus name shows up once the application is registered.
        self.wait_for("the application on the bus", self._registered)
        self.wait_for(
            "the session",
            lambda: self.state().get("client-state", [""])[0] == "ClientStateSession",
        )

    def chat_rows(self):
        """The rows of the chat list (id, title, unread), as now loaded."""
        path = self.out / "chats.txt"
        path.unlink(missing_ok=True)
        self.action("auto-list-chats")
        self.wait_for("chats.txt", path.exists, 5)
        return [line.split("\t") for line in path.read_text().splitlines()]

    def open_chat(self, chat_id):
        """Opens a chat once the chat list has it, as a user would."""
        self.wait_for(
            f"chat {chat_id} in the chat list",
            lambda: any(row[0] == str(chat_id) for row in self.chat_rows()),
        )
        self.action("auto-open-chat", f"int64 {chat_id}")

    def _registered(self):
        try:
            self.action("auto-state")
            return True
        except Failure:
            return False

    def quit(self):
        """Quits through the application's own action and checks the exit."""
        self.assert_alive()
        self.action("quit")
        try:
            code = self.process.wait(timeout=15)
        except subprocess.TimeoutExpired:
            self.process.send_signal(signal.SIGKILL)
            raise Failure("the application did not quit")
        if code != 0:
            raise Failure(f"the application quit with {code}")

    def diagnostics(self):
        """The last reported state and requests, for a failure report."""
        parts = []
        state = self.out / "state.txt"
        if state.exists():
            lines = state.read_text().splitlines()
            parts.append("--- last state.txt (head)\n" + "\n".join(lines[:12]))
        if self.request_log.exists():
            requests = self.request_log.read_text().splitlines()[-8:]
            parts.append("--- last requests\n" + "\n".join(r[:200] for r in requests))
        return "\n".join(parts)

    def close(self, keep_to=None):
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait()
        self.stderr.close()
        log = self.stderr_path.read_text(errors="replace")
        if keep_to:
            dest = pathlib.Path(keep_to) / self.name
            shutil.copytree(self.root, dest, dirs_exist_ok=True)
        shutil.rmtree(self.root, ignore_errors=True)
        return log


# --- the tests -------------------------------------------------------------


def test_chat_list_open_and_send(app):
    app.wait_until_logged_in()

    # The chats arrive with the updates of loadChats.
    rows = app.wait_for("both chats", lambda: (r := app.chat_rows()) and len(r) == 2 and r)
    assert [r[:2] for r in rows] == [["1001", "Alice Example"], ["1002", "Bob Example"]], rows
    assert rows[0][2] == "1", f"Alice's chat has one unread message: {rows}"

    app.open_chat(1001)
    state = app.wait_for(
        "the history of Alice's chat",
        lambda: (s := app.state()).get("open-chat", [None])[0] == "1001"
        and len(s["messages"]) == 3
        and s,
    )
    assert [m[0] for m in state["messages"]] == [3, 2, 1], state["messages"]
    assert app.requests("openChat"), "openChat was not requested"
    # The chat has an unread message, so the history is loaded around the
    # last read one (2), including newer messages (a negative offset), not
    # from the end (the message loading of aleks-demin/next@78359245).
    first = app.requests("getChatHistory")[0]["request"]
    assert first["chat_id"] == 1001 and first["from_message_id"] == 2, first
    assert first["offset"] < 0, first

    png = app.screenshot("chat")
    assert png.startswith(b"\x89PNG"), "the screenshot is not a PNG"

    app.action("auto-send-text", "'Hello from the e2e test'")
    state = app.wait_for(
        "the sent message in the history",
        lambda: (s := app.state())
        and any(
            text == "Hello from the e2e test" and 1 << 30 <= id_ < 1 << 40
            for id_, text in s["messages"]
        )
        and s,
    )
    sent = app.requests("sendMessage")
    assert len(sent) == 1, sent
    assert sent[0]["request"]["input_message_content"]["text"]["text"] == "Hello from the e2e test"
    # The pending copy was replaced by the sent message.
    assert not any(id_ >= 1 << 40 for id_, _ in state["messages"]), state["messages"]

    app.quit()
    assert app.requests("close"), "TDLib was not closed on quit"
    app.assert_all_requests_supported()


def composer(app):
    """The state of the composer: whether it has the focus, the heights of
    the whole field, of its scrolled part and of the text, the scroll
    position, range and page, the top and height of the cursor in the scrolled
    part, and the items of its open menu."""
    fields = app.state().get("composer")
    if not fields:
        return None
    focus, height, scrolled, text, value, upper, page, cursor_top, cursor_height, menu = fields
    return {
        "focus": focus == "true", "height": int(height), "scrolled": int(scrolled),
        "text": int(text), "value": float(value), "upper": float(upper), "page": float(page),
        "cursor-top": float(cursor_top), "cursor-height": int(cursor_height),
        "menu": menu.split(",") if menu else [],
    }


def type_into_composer(app, text):
    escaped = text.replace("\\", "\\\\").replace("'", "\\'").replace("\n", "\\n")
    app.action("auto-composer-text", f"'{escaped}'")


def test_composer_grows_with_the_text(app):
    app.wait_until_logged_in()
    app.wait_for("the chats", lambda: len(app.chat_rows()) == 2)
    app.open_chat(1002)
    app.wait_for("Bob's chat", lambda: app.state().get("open-chat", [None])[0] == "1002")

    # The cursor is in the composer of an opened chat.
    app.wait_for("the focus in the composer", lambda: (c := composer(app)) and c["focus"])

    # Each new line grows the field by a line, the text filling it from the
    # top edge to the bottom one, until the field is at its highest; the
    # text is then scrolled to keep the cursor in sight.
    previous = composer(app)
    for line in range(1, 16):
        type_into_composer(app, f"\nline {line}")
        app.wait_for(
            f"the composer with {line + 1} lines",
            lambda: (c := composer(app)) and c["upper"] > previous["upper"],
        )
        time.sleep(0.3)  # The field grows on the next frame.
        c = composer(app)
        assert c["upper"] == previous["upper"] + c["cursor-height"], (
            f"line {line}: the text did not grow by a line: {previous} -> {c}"
        )
        at_highest = c["upper"] > c["scrolled"]
        if not at_highest:
            assert c["value"] == 0, f"line {line}: the text is scrolled under the top edge: {c}"
            assert c["scrolled"] == c["upper"], f"line {line}: the field does not fit the text: {c}"
        else:
            assert c["scrolled"] == 200, f"line {line}: {c}"
            # Up to the last line, as GTK does without its bottom margin.
            end = c["upper"] - c["scrolled"]
            assert end - 6 <= c["value"] <= end, (
                f"line {line}: the text is not scrolled to its end: {c}"
            )
        # The cursor, at the end of the text, is in sight.
        assert 0 <= c["cursor-top"] <= c["scrolled"] - c["cursor-height"], f"line {line}: {c}"
        previous = c
    assert previous["upper"] > previous["scrolled"], f"the field never got to its highest: {previous}"
    app.screenshot("composer-full")

    # A long paragraph wraps into lines the same way. In another chat, whose
    # composer has the cursor as well.
    app.open_chat(1001)
    app.wait_for(
        "the empty composer of Alice's chat",
        lambda: app.state().get("open-chat", [None])[0] == "1001"
        and (c := composer(app)) and c["focus"] and c["upper"] < 30,
    )
    grown = 0
    previous = composer(app)
    for word in range(1, 160):
        type_into_composer(app, f"word{word} ")
        if word % 8:
            continue
        time.sleep(0.3)
        c = composer(app)
        if c["upper"] > previous["upper"]:
            grown += 1
        if c["upper"] <= 200:
            assert c["value"] == 0, f"word {word}: the text is scrolled under the top edge: {c}"
            assert c["scrolled"] == max(c["upper"], previous["scrolled"]), (
                f"word {word}: the field does not fit the text: {c}"
            )
        assert 0 <= c["cursor-top"] <= c["scrolled"] - c["cursor-height"], f"word {word}: {c}"
        previous = c
    assert grown >= 10, f"the paragraph did not wrap into lines: {previous}"
    app.screenshot("composer-paragraph")


def test_composer_menu_on_long_press(app):
    app.wait_until_logged_in()
    app.wait_for("the chats", lambda: len(app.chat_rows()) == 2)
    app.open_chat(1002)
    app.wait_for("the focus in the composer", lambda: (c := composer(app)) and c["focus"])
    type_into_composer(app, "Hello")

    # A long press opens the menu of the text, with paste and emoji, as a
    # right click does.
    app.action("auto-composer-menu")
    c = app.wait_for("the menu of the composer", lambda: (c := composer(app)) and c["menu"] and c)
    for item in ("Paste", "Insert Emoji"):
        assert item in c["menu"], f"no {item} in the menu: {c['menu']}"
    app.screenshot("composer-menu")


def test_login_with_phone_number(app):
    app.wait_for("the application on the bus", app._registered)
    app.wait_for(
        "the login screen",
        lambda: app.state().get("client-state", [""])[0] == "ClientStateAuth",
    )
    # Telegram names the session after the device model in the list of
    # active sessions of the account.
    params = app.requests("setTdlibParameters")
    assert params and params[0]["request"]["device_model"] == "Paper Plane", params
    app.action("auto-submit-phone", "'9996612345'")
    app.wait_for("the code request", lambda: app.requests("setAuthenticationPhoneNumber"))
    app.action("auto-submit-code", "'00000'")
    app.wait_for("the rejected code", lambda: app.requests("checkAuthenticationCode"))
    app.assert_alive()
    app.action("auto-submit-code", "'12345'")
    app.wait_for(
        "the session",
        lambda: app.state().get("client-state", [""])[0] == "ClientStateSession",
    )
    app.quit()
    app.assert_all_requests_supported()


def test_telegram_api_credentials_of_the_user(app):
    """The credentials in telegram-api.conf replace those of the build; a
    broken file is reported and leaves those of the build in place."""

    def credentials(start):
        params = app.wait_for(
            f"the tdlib parameters of start {start}",
            lambda: (p := app.requests("setTdlibParameters")) and len(p) == start and p,
        )
        request = params[-1]["request"]
        return request["api_id"], request["api_hash"]

    app.wait_for("the application on the bus", app._registered)
    builtin = credentials(1)
    assert builtin[0] != 137, builtin
    app.quit()

    conf = app.root / "config/paper-plane-devel/telegram-api.conf"
    conf.parent.mkdir(exist_ok=True)
    (conf.parent / "hash").write_text("0123456789abcdef0123456789abcdef\n")
    conf.write_text("[Telegram API]\napi_id=137\napi_hash_file=hash\n")
    app.restart(app.env["FAKE_TDJSON_SCENARIO"])
    app.wait_for("the application on the bus", app._registered)
    assert credentials(2) == (137, "0123456789abcdef0123456789abcdef")
    app.quit()

    conf.write_text("[Telegram API]\napi_id=137\n")
    app.restart(app.env["FAKE_TDJSON_SCENARIO"])
    app.wait_for("the application on the bus", app._registered)
    assert credentials(3) == builtin
    app.stderr.flush()
    assert "Using the builtin Telegram API credentials" in app.stderr_path.read_text(
        errors="replace"
    )
    app.quit()


def test_survives_failing_view_messages(app):
    """TDLib may reject viewMessages; opening an unread chat must not crash."""
    app.wait_until_logged_in()
    app.open_chat(1001)
    app.wait_for("the viewMessages request", lambda: app.requests("viewMessages"), 30)
    time.sleep(1)
    app.assert_alive()
    app.quit()


def test_survives_failing_open_and_close_chat(app):
    """TDLib rejects openChat and closeChat for a chat it no longer knows;
    the result was unwrapped, so opening or leaving such a chat aborted."""
    app.wait_until_logged_in()
    app.open_chat(1001)
    app.wait_for("the openChat request", lambda: app.requests("openChat"))
    app.open_chat(1002)
    app.wait_for("the closeChat request", lambda: app.requests("closeChat"))
    time.sleep(1)
    app.assert_alive()
    app.quit()


def test_survives_failing_get_me(app):
    """TDLib rejects getMe after authorizationStateReady; its result was
    unwrapped, so the application aborted right after the start."""
    app.wait_for("the application on the bus", app._registered)
    app.wait_for("the getMe request", lambda: app.requests("getMe"))
    time.sleep(1)
    app.assert_alive()
    assert app.state().get("client-state", [""])[0] != "ClientStateSession"
    app.quit()


def test_survives_unsupported_auth_state(app):
    """TDLib asks for a login email address, which Paper Plane does not
    implement; it used to abort (unreachable!) and must keep running."""
    app.wait_for("the application on the bus", app._registered)
    app.wait_for("the tdlib parameters", lambda: app.requests("setTdlibParameters"))
    time.sleep(1)
    app.assert_alive()
    assert app.state().get("client-state", [""])[0] == "ClientStateAuth"
    app.stderr.flush()
    assert "Unsupported state during auth" in app.stderr_path.read_text(errors="replace"), (
        "the app did not get the email address state"
    )
    app.quit()


def test_media_replies_reactions_and_permissions(app):
    app.wait_until_logged_in()
    app.open_chat(1003)
    app.wait_for(
        "the history of Carol's chat",
        lambda: len(app.state()["messages"]) == 4,
    )

    # The photo is downloaded and shown once the download completes: the
    # progress and completion reach the waiting widget (7679e134).
    downloads = app.wait_for("the photo download", lambda: app.requests("downloadFile"))
    assert downloads[0]["request"]["file_id"] == 103001, downloads
    app.wait_for("the photo on screen", lambda: int(app.state()["pictures"][0]) >= 1)

    # The reply shows the message it replies to (78359245).
    app.wait_for(
        "the reply preview",
        lambda: any("Sunset at the lake" in r for r in app.state()["reply"]),
    )

    # A reaction is added and removed again through the model
    # (Message::toggle_reaction, 18fb29ce).
    # Custom emoji and paid reactions are shown too: the chip of the custom
    # emoji asks TDLib for its sticker.
    assert app.state()["reactions"][3] == "👍2,[ce137]3,⭐10"
    stickers = app.wait_for(
        "the sticker of the custom emoji",
        lambda: app.requests("getCustomEmojiStickers"),
    )
    assert stickers[0]["request"]["custom_emoji_ids"] in ([137], ["137"]), stickers
    app.action("auto-react", "(int64 3, '👍')")
    app.wait_for(
        "the added reaction",
        lambda: app.state()["reactions"][3] == "👍3*,[ce137]3,⭐10",
    )
    assert app.requests("addMessageReaction")[0]["request"]["message_id"] == 3
    app.action("auto-react", "(int64 3, '👍')")
    app.wait_for(
        "the removed reaction",
        lambda: app.state()["reactions"][3] == "👍2,[ce137]3,⭐10",
    )
    assert app.requests("removeMessageReaction"), "the reaction was not removed"
    # Paid reactions cost Telegram Stars and are never sent; a custom emoji
    # is sent as one.
    app.action("auto-react", "(int64 3, '⭐')")
    app.action("auto-react", "(int64 3, '[ce137]')")
    app.wait_for(
        "the added custom emoji",
        lambda: app.state()["reactions"][3] == "👍2,[ce137]4*,⭐10",
    )
    added = [r["request"]["reaction_type"] for r in app.requests("addMessageReaction")]
    assert len(added) == 2, added
    assert added[1]["@type"] == "reactionTypeCustomEmoji", added

    # Whether a message can be edited comes from getMessageProperties, which
    # is only fetched when its menu opens, not for every loaded message
    # (78359245, 1e1e3ad7).
    assert not app.requests("getMessageProperties"), "properties fetched before a menu opened"
    assert app.state()["can-edit"][4] == "false"
    app.action("auto-fetch-properties", "int64 4")
    app.action("auto-fetch-properties", "int64 3")
    app.wait_for(
        "the message properties",
        lambda: app.state()["can-edit"].get(4) == "true",
    )
    assert app.state()["can-edit"][3] == "false"
    asked = {r["request"]["message_id"] for r in app.requests("getMessageProperties")}
    assert {3, 4} <= asked, asked

    # A tap opens the menu of a message with its reactions first
    # (getMessageAvailableReactions).
    app.action("auto-message-menu", "int64 3")
    app.wait_for("the menu with its reactions", lambda: (app.out / "message-menu.png").exists())
    assert app.requests("getMessageAvailableReactions")[-1]["request"]["message_id"] == 3

    app.quit()
    app.assert_all_requests_supported()


def test_animated_emoji_have_skin_tones(app):
    """A single emoji with a skin tone modifier is the animation of the emoji
    without it, which TDLib sends with the Fitzpatrick type of the modifier
    (animatedEmoji.fitzpatrick_type); it is drawn with that skin tone, as
    Telegram Desktop does."""
    app.wait_until_logged_in()
    app.open_chat(1004)
    app.wait_for(
        "the animations of the three emoji",
        lambda: len(app.state()["animations"]) == 3,
    )
    assert app.state()["animations"] == {1: "none", 2: "Type6", 3: "Type3"}
    stickers = {r["request"]["file_id"] for r in app.requests("downloadFile")}
    assert len(stickers) == 3, stickers
    app.screenshot("animated-emoji")

    app.quit()
    app.assert_all_requests_supported()


def test_gifs_play_and_pause_on_click(app):
    """A GIF at the bottom of a scrolled chat is downloaded, then played
    inline by a click, paused by the next one and played again by a third
    (fix/gif-playback): the tile keeps its click handler once its stream is
    created, and counts as visible although the chat is scrolled. Before
    the click, the first frame of its MPEG4 thumbnail is the preview, not
    the blurred minithumbnail (fix/gif-thumbnail). Autoplay is off, as
    it would play the GIF before the click."""
    app.wait_until_logged_in()
    app.action("auto-set-boolean", "('autoplay-animations', false)")
    app.open_chat(1005)
    app.wait_for("the GIF in the history", lambda: app.state()["gifs"].get(32) == "none")
    # The GIF is in the history before the messages fill the view, which is
    # scrolled to the bottom only then.
    state, _ = history_filled(app, 1005, 32)
    assert float(state["scroll"][0]) > 0, f"the chat is not scrolled: {state['scroll']}"

    def downloaded():
        return {d["request"]["file_id"] for d in app.requests("downloadFile")}

    app.wait_for("the GIF and its thumbnail downloaded", lambda: {105032, 1105032} <= downloaded())
    time.sleep(0.5)  # The download status reaches the tile.
    assert app.state()["gifs"][32] == "none", "played before a click"
    assert app.state()["gif-shown"][32] == "preview", "no preview before a click"
    # The MPEG4 thumbnail is 64 pixels wide, the minithumbnail 4: a GIF
    # used to be previewed by a smudge, as its thumbnail was decoded as an
    # image (fix/gif-thumbnail).
    app.wait_for(
        "the frame of the thumbnail as the preview",
        lambda: app.state()["gif-preview-width"].get(32) == 64,
    )
    app.screenshot("gif-preview")

    def gif():
        return app.state()["gifs"].get(32)

    def shown():
        return app.state()["gif-shown"].get(32)

    app.action("auto-click-animations")
    app.wait_for("the GIF playing after a click", lambda: gif() == "playing")
    app.screenshot("gif-playing")
    # The preview is an overlay above the stream: left in place, it hid the
    # playing GIF on the phone (fix/gif-playback).
    assert shown() == "stream", "the blurred preview hides the playing GIF"

    app.action("auto-click-animations")
    app.wait_for("the GIF paused by the second click", lambda: gif() == "paused")
    time.sleep(0.5)
    assert gif() == "paused", "the paused GIF resumed by itself"
    assert shown() == "stream", "the paused GIF is hidden by its preview"

    app.action("auto-click-animations")
    app.wait_for("the GIF playing again after the third click", lambda: gif() == "playing")
    assert shown() == "stream", "the blurred preview hides the playing GIF"

    app.quit()
    app.assert_all_requests_supported()


def test_polls_vote_retract_and_stop(app):
    """Polls show as the official clients do: before a vote their options
    are buttons, after it (or once closed) their results. A click on an
    option of a single answer poll votes (setPollAnswer); a poll with
    multiple answers votes with its Vote button; a wrong answer of a quiz
    shows the correct one; "Retract Vote" takes the vote back and "Stop
    Poll" closes the own poll after the confirmation."""
    app.wait_until_logged_in()
    app.open_chat(1001)
    app.wait_for("the five polls", lambda: len(app.state()["polls"]) == 5)

    def poll(id_):
        return app.state()["polls"][id_]

    assert poll(1) == ("Anonymous Poll", "4 votes", "vote", "Pizza:0:;Sushi:0:;Soup:0:"), poll(1)
    assert poll(2)[:3] == ("Public Poll", "5 votes", "vote"), poll(2)
    assert poll(3)[:3] == ("Anonymous Quiz", "7 answers", "vote"), poll(3)
    assert poll(4) == ("Final Results", "7 votes", "results", "Yes:71:;No:28:"), poll(4)
    app.screenshot("polls-before-voting")

    # A single answer poll votes on the click.
    app.action("auto-poll-click", "(int64 1, 0)")
    app.wait_for("the results of the first poll", lambda: poll(1)[2] == "results")
    assert poll(1) == ("Anonymous Poll", "5 votes", "results", "Pizza:80:c;Sushi:20:;Soup:0:"), poll(1)
    assert app.requests("setPollAnswer")[-1]["request"]["option_ids"] == [0]

    # A poll with multiple answers votes with the Vote button.
    app.action("auto-poll-click", "(int64 2, 0)")
    app.action("auto-poll-click", "(int64 2, 2)")
    app.action("auto-poll-vote", "int64 2")
    app.wait_for("the results of the second poll", lambda: poll(2)[2] == "results")
    assert app.requests("setPollAnswer")[-1]["request"]["option_ids"] == [0, 2]
    assert poll(2)[3] == "Monday:42:c;Tuesday:28:;Wednesday:28:c", poll(2)

    # A wrong answer of a quiz shows the correct one.
    app.action("auto-poll-click", "(int64 3, 1)")
    app.wait_for("the results of the quiz", lambda: poll(3)[2] == "results")
    assert poll(3)[3] == "10001001:50:r;10010001:37:c;11001000:12:", poll(3)
    app.screenshot("polls-after-voting")

    # The vote of the first poll is taken back.
    app.action("auto-row-action", "('retract-vote', int64 1)")
    app.wait_for("the first poll open again", lambda: poll(1)[2] == "vote")
    assert app.requests("setPollAnswer")[-1]["request"]["option_ids"] == []
    assert poll(1)[1] == "4 votes", poll(1)

    # The own poll is stopped after the confirmation.
    app.action("auto-fetch-properties", "int64 5")
    time.sleep(0.5)  # The properties of the message reach the row.
    app.action("auto-row-action", "('stop-poll', int64 5)")
    time.sleep(0.5)  # The dialog is presented.
    app.action("auto-dialog-response", "'stop'")
    app.wait_for("the own poll closed", lambda: poll(5)[0] == "Final Results")
    assert len(app.requests("stopPoll")) == 1
    assert poll(5)[2] == "results", poll(5)

    app.quit()
    app.assert_all_requests_supported()


def test_links_and_tables(app):
    """Mentions are links, the menu opened on a link copies it apart from the
    text, and the tables of rich messages are drawn as tables, on a phone
    too."""
    app.wait_until_logged_in()
    app.open_chat(1001)
    time.sleep(1)  # The messages are laid out.
    app.screenshot("links-and-tables")

    menu = app.out / "message-menu.png"

    def menu_of(action, id_):
        menu.unlink(missing_ok=True)
        app.action(action, f"int64 {id_}")
        image = app.wait_for("the menu", lambda: menu.exists() and menu.read_bytes())
        menu.rename(app.out / f"{action}-{id_}.png")
        return image

    # The menu has one item more on a link than elsewhere on the message, and
    # another one on a mention than on a link.
    plain = menu_of("auto-message-menu", 1)
    mention = menu_of("auto-link-menu", 1)
    link = menu_of("auto-link-menu", 2)
    assert len({plain, mention, link}) == 3
    menu_of("auto-link-menu", 3)
    app.action("auto-row-action", "('copy-username', int64 3)")
    app.wait_for("the username copied", lambda: "Copied to clipboard" in app.state().get("toast", []))

    app.action("auto-window-size", "(360, 720)")
    time.sleep(0.5)  # The layout of the phone settles.
    app.screenshot("links-and-tables-phone")

    app.quit()
    app.assert_all_requests_supported()


def test_voice_notes_are_transcribed(app):
    """The button of a voice note asks Telegram for its transcript, which
    shows below it as it arrives, can be hidden and shown again without
    another request; a refusal is told."""
    app.wait_until_logged_in()
    app.open_chat(1001)

    def voice(id_):
        return app.state()["voices"].get(id_)

    app.wait_for("the transcript button", lambda: voice(2) == ("show", ""))
    app.action("auto-transcribe", "int64 2")
    app.wait_for("the partial transcript", lambda: voice(2) == ("busy", "Call me…"))
    app.wait_for("the transcript", lambda: voice(2) == ("hide", "Call me at 137"))
    app.screenshot("voice-transcript")
    app.action("auto-transcribe", "int64 2")
    app.wait_for("the hidden transcript", lambda: voice(2) == ("show", ""))
    app.action("auto-transcribe", "int64 2")
    app.wait_for("the transcript again", lambda: voice(2) == ("hide", "Call me at 137"))
    assert len(app.requests("recognizeSpeech")) == 1

    app.action("auto-transcribe", "int64 3")
    app.wait_for("the refusal", lambda: any("too long" in t for t in app.state().get("toast", [])))
    assert voice(3) == ("show", "Too long"), voice(3)

    app.quit()
    app.assert_all_requests_supported()


def test_speech_is_recognized_on_this_computer(app):
    """Without a speech model the user is asked before it is downloaded; with
    one a voice note is transcribed without Telegram, and a message can be
    dictated into the composer (with a fixed text instead of a model)."""
    app.wait_until_logged_in()
    app.open_chat(1001)

    def voice(id_):
        return app.state()["voices"].get(id_)

    def text():
        return app.state().get("composer-text", [None])[0]

    def dictation():
        return app.state()["dictation"][0]

    # Telegram cannot transcribe it for the user, but this computer can.
    app.wait_for("the transcript button", lambda: voice(2) == ("show", ""))
    app.action("auto-transcribe", "int64 2")
    app.wait_for("the question", lambda: "Speech Model" in app.state().get("alert", [""])[0])
    app.screenshot("speech-model-question")
    app.action("auto-dialog-response", "'cancel'")
    app.wait_for("the closed question", lambda: "alert" not in app.state())
    app.action("auto-dictate")
    app.wait_for("the question again", lambda: "alert" in app.state())
    app.action("auto-dialog-response", "'cancel'")
    app.wait_for("the closed question", lambda: "alert" not in app.state())
    assert voice(2) == ("show", "") and dictation() == "idle"

    app.action("auto-fake-speech", "true")
    app.action("auto-transcribe", "int64 2")
    app.wait_for("the transcript", lambda: voice(2) == ("hide", "Call me at 137"))
    assert not app.requests("recognizeSpeech")

    # Dictated after what is typed already, and sent with its last words.
    type_into_composer(app, "Bob:")
    app.action("auto-dictate")
    app.wait_for("the dictated text", lambda: text() == "Bob: Call me at")
    assert dictation() == "listening"
    app.screenshot("dictation")
    app.action("auto-dictate")
    app.wait_for("the last words", lambda: text() == "Bob: Call me at 137.")
    app.wait_for("the end of the dictation", lambda: dictation() == "idle")

    app.action("auto-dictate")
    app.wait_for("more text", lambda: text() == "Bob: Call me at 137. Call me at")
    app.action("auto-composer-send")
    sent = app.wait_for("the sent message", lambda: app.requests("sendMessage"))
    sent = sent[0]["request"]["input_message_content"]["text"]["text"]
    assert sent == "Bob: Call me at 137. Call me at 137.", sent
    app.wait_for("the empty composer", lambda: text() == "" and dictation() == "idle")

    # Another chat turns the microphone off, and gets none of the text.
    app.action("auto-dictate")
    app.wait_for("the dictated text", lambda: text() == "Call me at")
    app.open_chat(1002)
    app.wait_for("the other composer", lambda: text() == "")
    assert dictation() == "idle"
    time.sleep(0.5)
    assert text() == "", text()

    app.quit()
    app.assert_all_requests_supported()


def test_gifs_are_previewed_by_their_thumbnail(app):
    """The preview of a GIF that is not downloaded is the first frame of its
    MPEG4 thumbnail (fix/gif-thumbnail), not the blurred minithumbnail. The
    GIF itself, whose first frame would do as well, must not be there."""
    app.wait_until_logged_in()
    app.action("auto-set-boolean", "('auto-download-videos', false)")
    app.open_chat(1005)
    app.wait_for(
        "the frame of the thumbnail as the preview",
        lambda: app.state().get("gif-preview-width", {}).get(32) == 64,
    )
    downloaded = {d["request"]["file_id"] for d in app.requests("downloadFile")}
    assert 105032 not in downloaded, "the GIF was downloaded"
    app.quit()
    app.assert_all_requests_supported()


def test_gifs_without_a_thumbnail_show_their_first_frame(app):
    """A GIF whose thumbnail is missing, or could not be downloaded, is
    previewed by the first frame of its own video, not by the blurred
    minithumbnail (fix/gif-test-flake). A failed download is tried again
    when the GIF is shown again."""
    app.wait_until_logged_in()
    app.action("auto-set-boolean", "('autoplay-animations', false)")
    app.open_chat(1005)

    def widths():
        return app.state().get("gif-preview-width", {})

    # The minithumbnail is 4 pixels wide, the video 64.
    app.wait_for("the frame of the GIF without a thumbnail", lambda: widths().get(31) == 64)
    app.wait_for("the frame of the GIF whose thumbnail failed", lambda: widths().get(32) == 64)
    assert app.state()["gifs"][31] == "none", "played before a click"
    app.screenshot("gif-first-frame")

    def attempts():
        return sum(d["request"]["file_id"] == 1105032 for d in app.requests("downloadFile"))

    before = attempts()
    assert before >= 1, "the thumbnail was not asked for"
    # The search hides the history and shows the same rows again, unlike
    # another chat, which makes new rows.
    app.hotkey("<Control>f")
    app.wait_for("the search", lambda: app.state()["chat-search"][0] == "Results")
    time.sleep(0.5)
    assert attempts() == before, "asked for the thumbnail of a hidden GIF"
    app.action("auto-chat-search-key", "'Escape'")
    app.wait_for("another try to download the thumbnail", lambda: attempts() > before)
    app.wait_for("the frame after coming back", lambda: widths().get(32) == 64)
    app.quit()
    app.assert_all_requests_supported()


def test_gifs_autoplay(app):
    """With autoplay on (the default), a GIF plays muted and looping once it
    is downloaded and visible, with no click; a click pauses it."""
    app.wait_until_logged_in()
    app.open_chat(1005)

    def gif():
        return app.state()["gifs"].get(32)

    app.wait_for("the GIF playing by itself", lambda: gif() == "playing", 30)
    assert app.state()["gif-shown"][32] == "stream", "the preview hides the playing GIF"
    app.action("auto-click-animations")
    app.wait_for("the GIF paused by a click", lambda: gif() == "paused")
    app.quit()
    app.assert_all_requests_supported()


def test_album_photos_open_as_clicked(app):
    """A click on a photo of an album opens this photo, sharp and without a
    download button, however often the viewer is opened, and its preview is
    never worse than what the album shows. The chat shows the size `x` (565
    pixels), the viewer the size `y` (904), another file."""
    app.wait_until_logged_in()
    app.open_chat(1010)
    album = [11, 12, 13, 14]
    app.wait_for(
        "the photos of the album, sharp",
        lambda: all(app.state().get("photo-width", {}).get(id) == 565 for id in album),
    )
    app.screenshot("album")

    def viewer():
        shown = app.state().get("viewer")
        return shown and (int(shown[0]), int(shown[1]), shown[2])

    for photo in [14, 11, 13, 12, 14, 12, 11, 14]:
        app.action("auto-click-photo", f"int64 {photo}")
        first = app.wait_for("the media viewer", viewer)
        assert first[0] == photo, f"photo {photo} was clicked, {first[0]} is shown"
        assert first[1] >= 565, f"a blurred preview of {first[1]} pixels"
        app.wait_for(
            f"photo {photo} in its full size, without a download button",
            lambda: viewer() == (photo, 904, "false"),
        )
        # The older photo of the chat was added before the album.
        time.sleep(0.3)
        assert viewer() == (photo, 904, "false"), viewer()
        app.screenshot(f"viewer-{photo}")
        app.action("auto-hotkey", "'Escape'")
        app.wait_for("the media viewer closed", lambda: not viewer())
    app.quit()
    app.assert_all_requests_supported()


def test_opened_photos_are_downloaded_without_auto_download(app):
    """With automatic downloads off, a photo opened from the chat is
    downloaded in the size of the viewer: opening it asks for it."""
    app.wait_until_logged_in()
    app.action("auto-set-boolean", "('auto-download-media', false)")
    app.open_chat(1010)
    app.wait_for(
        "the photos offering a download",
        lambda: int(app.state().get("download-offers", ["0"])[0]) >= 4,
    )
    # The minithumbnail is shown smoothly enlarged, not in blocks.
    assert app.state()["photo-width"][14] == 28 * 4, app.state()["photo-width"]
    app.screenshot("album-previews")
    app.action("auto-download-media")
    app.wait_for("the photo in the chat", lambda: app.state()["photo-width"][14] == 565)
    app.action("auto-click-photo", "int64 14")
    app.wait_for(
        "the photo in its full size",
        lambda: app.state().get("viewer") == ["14", "904", "false"],
    )
    ids = [r["request"]["file_id"] for r in app.requests("downloadFile")]
    assert 3014 in ids and 3013 not in ids, ids
    app.quit()
    app.assert_all_requests_supported()


def test_photos_download_on_click_without_auto_download(app):
    """With automatic downloads off, a photo is not downloaded until it is
    clicked; then it is downloaded and shown (7679e134)."""
    app.wait_until_logged_in()
    app.action("auto-set-boolean", "('auto-download-media', false)")
    app.open_chat(1003)
    app.wait_for(
        "the photo offering a download",
        lambda: int(app.state().get("download-offers", ["0"])[0]) >= 1,
    )
    time.sleep(1)
    assert not app.requests("downloadFile"), "downloaded without a click"
    assert int(app.state()["pictures"][0]) == 0, "a photo is shown without its file"

    app.action("auto-download-media")
    downloads = app.wait_for("the photo download", lambda: app.requests("downloadFile"))
    assert downloads[0]["request"]["file_id"] == 103001, downloads
    app.wait_for(
        "the photo on screen",
        lambda: (s := app.state()) and int(s["pictures"][0]) >= 1
        and s["download-offers"] == ["0"] and s,
    )
    app.quit()
    app.assert_all_requests_supported()


def test_runs_in_the_background(app):
    """With run-in-background (the default), closing the window keeps the
    application running without an open chat; activating it again shows the
    window and reopens the chat (5418fc72)."""
    app.wait_until_logged_in()
    app.open_chat(1001)
    app.wait_for("the opened chat", lambda: app.requests("openChat"))
    opened = len(app.requests("openChat"))

    app.action("auto-close-window")
    app.wait_for("the hidden window", lambda: app.state()["window"][0] == "false")
    app.wait_for("the closed chat", lambda: app.requests("closeChat"))
    time.sleep(1)
    app.assert_alive()

    gdbus_activate()
    app.wait_for("the window again", lambda: app.state()["window"][0] == "true")
    app.wait_for("the reopened chat", lambda: len(app.requests("openChat")) > opened)

    # Without run-in-background, closing the window quits.
    app.action("auto-set-boolean", "('run-in-background', false)")
    app.action("auto-close-window")
    try:
        code = app.process.wait(timeout=15)
    except subprocess.TimeoutExpired:
        raise Failure("closing the window did not quit")
    assert code == 0, code
    assert app.requests("close"), "TDLib was not closed"


def test_messages_in_the_background_stay_unread(app):
    """A message that comes into the open chat while the window is closed is
    seen by nobody: it is read once the window is shown again."""
    app.wait_until_logged_in()
    app.open_chat(1005)
    app.wait_for("the history at the bottom",
                 lambda: (r := history_ids(app, 1005)) and r[1] and at_bottom(r[0]))

    app.action("auto-close-window")
    app.wait_for("the closed chat", lambda: app.requests("closeChat"))
    app.action("auto-search", "'zzfirst'")
    app.wait_for("the new message",
                 lambda: (r := history_ids(app, 1005)) and 301 in r[1])
    # The report of viewed messages is delayed.
    time.sleep(2)

    def viewed():
        return {i for r in app.requests("viewMessages") for i in r["request"]["message_ids"]}

    assert 301 not in viewed(), "read while the window was hidden"
    gdbus_activate()
    app.wait_for("the new message read", lambda: 301 in viewed())
    app.quit()
    app.assert_all_requests_supported()


def gdbus_activate():
    """Activates the application, as its launcher does."""
    result = subprocess.run(
        ["gdbus", "call", "--session", "--dest", APP_ID, "--object-path", OBJECT_PATH,
         "--method", "org.freedesktop.Application.Activate", "{}"],
        capture_output=True, text=True,
    )
    assert result.returncode == 0, result.stderr


def at_bottom(state):
    """Whether the history is filled and shown down to its bottom: an opened
    history is at the bottom of nothing before, and is then scrolled down
    while it is filled."""
    value, page, upper = (float(x) for x in state["scroll"])
    filling = state.get("filling", ["false"])[0] == "true"
    return not filling and upper > 0 and value + page >= upper - 2


def test_sending_reveals_the_message(app):
    """A message sent in a long chat with unread messages ends up in view at
    the bottom of the history, as in the official clients."""
    app.wait_until_logged_in()
    app.open_chat(1004)
    app.wait_for(
        "the history of Dave's chat",
        lambda: (s := app.state()).get("open-chat", [None])[0] == "1004"
        and len(s["messages"]) > 20 and "scroll" in s and s,
    )

    app.action("auto-send-text", "'Can you see this?'")
    state = app.wait_for(
        "the sent message at the bottom of the view",
        lambda: (s := app.state())
        and any(text == "Can you see this?" for _, text in s["messages"])
        and at_bottom(s)
        and s,
    )
    sent = [id_ for id_, text in state["messages"] if text == "Can you see this?"]
    assert len(sent) == 1, f"the sent message is shown {len(sent)} times"
    # At the sent message, the button is hidden, and shown above it.
    expect_corner(app, "no scroll-down button at the sent message", False, bottom=True)
    app.action("auto-scroll", "0.5")
    expect_corner(app, "the scroll-down button above the sent message", True, bottom=False)
    app.quit()
    app.assert_all_requests_supported()


def test_sending_a_photo_reveals_it(app):
    """A photo sent in a long chat opened at its bottom ends up in view at
    the bottom of the history, as a text message does, also once its upload
    is over and the pending photo is replaced by the sent one."""
    app.wait_until_logged_in()
    app.open_chat(1005)
    before = app.wait_for(
        "the history of Erin's chat at the bottom",
        lambda: (s := app.state()).get("open-chat", [None])[0] == "1005"
        and "scroll" in s and float(s["scroll"][2]) > float(s["scroll"][1])
        and at_bottom(s) and s,
    )
    newest = max(id_ for id_, _ in before["messages"])

    picture = png_file(app.out)
    app.action("auto-send-file", f"('{picture}', false)")
    time.sleep(0.3)
    app.screenshot("photo-pending")
    app.wait_for(
        "the sent photo at the bottom of the view",
        lambda: (s := app.state())
        and any(id_ > newest and 1 << 30 <= id_ < 1 << 40 for id_, _ in s["messages"])
        and at_bottom(s)
        and s,
    )
    # The upload takes 1.5 s (`upload_ms`): the pending photo is then
    # replaced by the sent one, and the view stays at the bottom.
    time.sleep(2.5)
    app.screenshot("photo-sent")
    state = app.state()
    assert at_bottom(state), state["scroll"]
    expect_corner(app, "no scroll-down button at the sent photo", False, bottom=True)
    app.quit()
    app.assert_all_requests_supported()


def test_long_chat_opens_at_the_bottom(app):
    """A long chat without unread messages opens at its newest messages,
    loading a page, not the whole history; a sent message is shown once at
    the bottom."""
    app.wait_until_logged_in()
    app.open_chat(1005)
    state = app.wait_for(
        "the history of Erin's chat at the bottom",
        lambda: (s := app.state()).get("open-chat", [None])[0] == "1005"
        and "scroll" in s and float(s["scroll"][2]) > float(s["scroll"][1])
        and at_bottom(s) and s,
    )
    time.sleep(1)
    state = app.state()
    assert at_bottom(state), state["scroll"]
    ids = [id_ for id_, _ in state["messages"]]
    assert ids[0] == 300, ids[:3]
    assert len(ids) < 150, f"{len(ids)} of 300 messages loaded at once"

    app.action("auto-send-text", "'Hello Erin'")
    state = app.wait_for(
        "the sent message at the bottom",
        lambda: (s := app.state())
        and any(text == "Hello Erin" and 1 << 30 <= id_ < 1 << 40 for id_, text in s["messages"])
        and at_bottom(s) and s,
    )
    assert [t for _, t in state["messages"]].count("Hello Erin") == 1
    app.quit()
    app.assert_all_requests_supported()


def history_ids(app, chat_id):
    """The loaded message ids of the open chat, once it is chat_id."""
    s = app.state()
    if s.get("open-chat", [None])[0] != str(chat_id) or "scroll" not in s:
        return None
    return s, [id_ for id_, _ in s["messages"]]


def history_filled(app, chat_id, complete, bottom=True):
    """Waits until the open history of chat_id is filled: its messages fill
    more than the view, so that it can be scrolled, or all `complete` of
    them are loaded; at the bottom, unless `bottom` is False. Returns the
    state and the ids."""
    def filled():
        r = history_ids(app, chat_id)
        if not r or r[0].get("filling", ["false"])[0] == "true":
            return None
        _, page, upper = (float(x) for x in r[0]["scroll"])
        if bottom and not at_bottom(r[0]):
            return None
        return (upper > page + 2 or len(set(r[1])) >= complete) and r
    return app.wait_for(f"the history of chat {chat_id} filled", filled, 15)


def test_history_is_filled_whatever_the_way_back(app):
    """TDLib answers the first request of an opened chat with the few
    messages it has in memory, and every request late (the scenario's
    history_first_page and history_delay_ms). A chat opened again after
    other chats still shows its history and loads older messages on a
    scroll up: after waiting in every chat, when the chats are switched
    faster than TDLib answers, when the view is scrolled up before it
    reached the bottom, and when new messages came meanwhile, so that it
    opens at them: that one request around the last read message used to
    be all, and the three messages of its answer, which fill no view and
    cannot be scrolled, stayed the whole history."""
    app.wait_until_logged_in()
    sizes = {1005: 300, 1003: 200, 1004: 100, 1002: 1}

    def scroll_up_loads(chat_id, ids, path):
        oldest = min(ids)
        app.action("auto-scroll", "0.0")
        app.wait_for(
            f"older messages of {chat_id} on a scroll up after {path}",
            lambda: (r := history_ids(app, chat_id)) and min(r[1]) < oldest and r,
        )

    paths = [
        ([1005], True),
        ([1002, 1003, 1005], True),
        ([1002, 1005], False),
        ([1003, 1002, 1005], False),
        ([1004, 1003, 1002, 1005], False),
        ([1003, 1005, 1003, 1005], False),
        ([1002, 1004], False),
        ([1005, 1002, 1004, 1005], False),
    ]
    for path, wait in paths:
        for chat_id in path[:-1]:
            app.open_chat(chat_id)
            if wait:
                history_filled(app, chat_id, sizes[chat_id])
        last = path[-1]
        app.open_chat(last)
        try:
            _, ids = history_filled(app, last, sizes[last])
        except Failure as e:
            raise Failure(f"after {path}: {e}")
        if sizes[last] > 100:
            scroll_up_loads(last, ids, path)

    # Scrolled up while the opened history is still on its way to the bottom.
    app.open_chat(1002)
    app.open_chat(1003)
    _, ids = history_filled(app, 1003, 200, bottom=False)
    scroll_up_loads(1003, ids, "an early scroll")

    # New messages come to the chat while another one is open.
    app.open_chat(1002)
    app.action("auto-search", "'zzerin'")
    app.wait_for(
        "the new messages of Erin",
        lambda: {r[0]: r[2] for r in app.chat_rows()}["1005"] == "2",
    )
    app.open_chat(1004)
    app.open_chat(1005)
    app.wait_for(
        "Erin's chat with the new messages",
        lambda: (r := history_ids(app, 1005)) and {301, 302} <= set(r[1]) and r,
    )
    try:
        state, ids = history_filled(app, 1005, 302, bottom=False)
    except Failure:
        state, ids = history_ids(app, 1005)
        raise Failure(
            f"Erin's chat stays at {len(ids)} messages after new ones came: "
            f"{ids}, scroll {state['scroll']}"
        )
    assert len(ids) == len(set(ids)), f"a message is shown twice: {ids}"
    # The newest messages are loaded, so the chat is read at the bottom.
    app.action("auto-history-action", "('scroll-down', int64 0)")
    app.wait_for(
        "Erin's chat read",
        lambda: {r[0]: r[2] for r in app.chat_rows()}["1005"] == "0",
    )
    _, ids = history_filled(app, 1005, 302)
    scroll_up_loads(1005, ids, "new messages")
    app.quit()
    app.assert_all_requests_supported()


def test_ghost_mode_keeps_viewed_messages_unread(app):
    """In ghost mode the messages of an opened chat are shown but not
    reported to TDLib: they stay unread, and the sender gets no read
    receipt. Off again, the messages viewed from then on are read."""
    app.wait_until_logged_in()
    # The chats are loaded after the login.
    unread_before = app.wait_for(
        "Dave's chat in the chat list",
        lambda: {r[0]: r[2] for r in app.chat_rows()}.get("1004"),
    )
    assert unread_before != "0", unread_before

    app.action("ghost-mode")
    app.open_chat(1004)
    app.wait_for("the history of Dave's chat", lambda: history_ids(app, 1004))
    app.action("auto-scroll", "0.5")
    # Longer than the delay of the reports of viewed messages.
    time.sleep(2)
    assert not app.requests("viewMessages"), app.requests("viewMessages")
    rows = {r[0]: r[2] for r in app.chat_rows()}
    assert rows["1004"] == unread_before, rows

    app.action("ghost-mode")
    app.action("auto-history-action", "('scroll-down', int64 0)")
    app.wait_for("the viewMessages request", lambda: app.requests("viewMessages"))
    app.wait_for(
        "the chat read",
        lambda: {r[0]: r[2] for r in app.chat_rows()}["1004"] == "0",
    )
    app.quit()
    app.assert_all_requests_supported()


def test_ghost_mode_of_a_contact_spares_the_other_chats(app):
    """Ghost mode of one contact: their messages are shown but stay unread,
    also after a restart, while the chat of somebody else is read."""
    # A key file instead of the memory backend, for the restart.
    app.process.kill()
    app.process.wait()
    app.env["GSETTINGS_BACKEND"] = "keyfile"
    scenario = app.env["FAKE_TDJSON_SCENARIO"]
    app.restart(scenario)

    def unread(chat_id):
        return {r[0]: r[2] for r in app.chat_rows()}[str(chat_id)]

    def viewed(chat_id):
        return [r for r in app.requests("viewMessages") if r["request"]["chat_id"] == chat_id]

    def contact_ghost_mode():
        state = app.state()
        assert state["ghost-mode"] == ["false"], state["ghost-mode"]
        return state.get("contact-ghost-mode")

    app.wait_until_logged_in()
    # Turned on before the chat is opened, no message is reported yet.
    gsettings_set(app, "ghost-mode-users", "[int64 1001]")
    app.quit()
    app.restart(scenario)
    app.wait_until_logged_in()

    app.open_chat(1001)
    app.wait_for("the history of Alice's chat", lambda: history_ids(app, 1001))
    app.wait_for("ghost mode for Alice", lambda: contact_ghost_mode() == ["true"])
    # Longer than the delay of the reports of viewed messages.
    time.sleep(2)
    assert not viewed(1001), viewed(1001)
    assert unread(1001) == "1", app.chat_rows()
    app.action("auto-screenshot", "'ghost-contact'")

    app.open_chat(1002)
    app.wait_for("Bob's chat read", lambda: viewed(1002) and unread(1002) == "0")
    assert contact_ghost_mode() == ["false"]
    assert not viewed(1001), viewed(1001)

    # The toggle of the header turns it off for Alice, and on for Bob.
    app.action("auto-history-action", "('ghost-contact', int64 0)")
    app.wait_for("ghost mode for Bob", lambda: contact_ghost_mode() == ["true"])
    app.open_chat(1001)
    app.wait_for("ghost mode for Alice", lambda: contact_ghost_mode() == ["true"])
    app.action("auto-history-action", "('ghost-contact', int64 0)")
    app.wait_for("no ghost mode for Alice", lambda: contact_ghost_mode() == ["false"])
    # Opened again, the chat is read.
    app.open_chat(1002)
    app.wait_for("ghost mode for Bob", lambda: contact_ghost_mode() == ["true"])
    app.open_chat(1001)
    app.wait_for("Alice's chat read", lambda: viewed(1001) and unread(1001) == "0")
    app.quit()
    app.assert_all_requests_supported()


def test_scrolling_loads_older_messages(app):
    """Scrolling to the top of a long chat loads older messages, and the
    scroll-down button brings the view back to the bottom."""
    app.wait_until_logged_in()
    app.open_chat(1005)
    state, ids = app.wait_for(
        "the history of Erin's chat at the bottom",
        lambda: (r := history_ids(app, 1005)) and r[1] and at_bottom(r[0]) and r,
    )
    oldest = min(ids)

    app.action("auto-scroll", "0.0")
    app.wait_for(
        "older messages loaded on scroll",
        lambda: (r := history_ids(app, 1005)) and min(r[1]) < oldest and r,
    )
    assert not at_bottom(app.state()), "scrolling up did not leave the bottom"

    app.action("auto-history-action", "('scroll-down', int64 0)")
    app.wait_for(
        "the view back at the bottom",
        lambda: (r := history_ids(app, 1005)) and at_bottom(r[0]) and r,
    )
    app.quit()
    app.assert_all_requests_supported()


def expect_corner(app, what, shown, unread=None, bottom=None):
    """Waits until the scroll-down button is shown or hidden (with `unread`
    on it, when given) and, when given, the view is at the bottom or not.
    Returns the state."""
    def ok(s):
        if "corner" not in s or "scroll" not in s:
            return None
        button, count, _ = corner(s)
        if button != shown or (unread is not None and count != unread):
            return None
        if bottom is not None and at_bottom(s) != bottom:
            return None
        return s
    return app.wait_for(what, lambda: ok(app.state()))


def test_scroll_down_button_follows_new_messages(app):
    """As in the official clients: a new message at the bottom is scrolled
    into view and read, and the button stays hidden; a new message while
    the view is above the bottom leaves the view where it is, and the
    button shows it as unread until it brings the view down to it."""
    app.wait_until_logged_in()
    app.open_chat(1005)
    expect_corner(app, "Erin's chat at the bottom", False, 0, bottom=True)

    app.action("auto-search", "'zzfirst'")
    app.wait_for(
        "the new message at the bottom, read",
        lambda: (r := history_ids(app, 1005)) and 301 in r[1] and at_bottom(r[0])
        and corner(r[0]) == (False, 0, 0)
        and {r[0]: r[2] for r in app.chat_rows()}.get("1005") == "0" and r,
    )

    app.action("auto-scroll", "0.5")
    expect_corner(app, "the button above the bottom", True, 0, bottom=False)
    app.action("auto-search", "'zzsecond'")
    state = expect_corner(app, "the new message counted on the button", True, 1, bottom=False)
    assert 302 in [i for i, _ in state["messages"]], "the new message is not loaded"

    app.action("auto-history-action", "('scroll-down', int64 0)")
    expect_corner(app, "the new message read at the bottom", False, 0, bottom=True)
    viewed = {i for r in app.requests("viewMessages") for i in r["request"]["message_ids"]}
    assert 302 in viewed, "the new message was not viewed"

    # Once more at the bottom, after the button brought the view there.
    # With the message there: the view was at the bottom already before it
    # came, and scrolled up before it, the message would be counted unread.
    app.action("auto-search", "'zzthird'")
    app.wait_for(
        "the third message read at the bottom",
        lambda: (r := history_ids(app, 1005)) and 303 in r[1] and at_bottom(r[0])
        and corner(r[0]) == (False, 0, 0) and r,
    )
    app.action("auto-scroll", "0.5")
    expect_corner(app, "the button above the bottom again", True, 0, bottom=False)
    app.quit()
    app.assert_all_requests_supported()


def test_new_messages_are_followed_after_the_view_shrinks(app):
    """A reply or a lower window makes the history lower. At the bottom it
    stays there, and a new message is scrolled into view; above the bottom
    the view stays where it is, and the button counts the new message.

    The list view moved the position short of the bottom when it got lower,
    which was taken for a scroll of the user: the new messages were no longer
    scrolled into view."""
    app.wait_until_logged_in()
    app.open_chat(1005)
    state = expect_corner(app, "Erin's chat at the bottom", False, 0, bottom=True)

    def shrunk(what, before, shown, bottom):
        page = float(before["scroll"][1])
        app.wait_for(what, lambda: float(app.state()["scroll"][1]) < page - 10)
        # Let the scroll to the bottom, if any, end.
        time.sleep(1)
        return expect_corner(app, what, shown, 0, bottom=bottom)

    def received(what, message_id):
        app.wait_for(
            what,
            lambda: (r := history_ids(app, 1005)) and message_id in r[1] and at_bottom(r[0])
            and corner(r[0]) == (False, 0, 0),
        )

    app.action("auto-history-action", "('reply', int64 300)")
    state = shrunk("the bottom above the reply", state, False, True)
    app.action("auto-search", "'zzfirst'")
    received("the new message above the reply", 301)

    app.action("auto-window-size", "(1280, 560)")
    state = shrunk("the bottom in the lower window", state, False, True)
    app.action("auto-search", "'zzsecond'")
    received("the new message in the lower window", 302)

    app.action("auto-scroll", "0.5")
    state = expect_corner(app, "the button above the bottom", True, 0, bottom=False)
    type_into_composer(app, "one\ntwo\nthree\nfour")
    state = shrunk("the view above the bottom, lower", state, True, False)
    value = float(state["scroll"][0])
    app.action("auto-search", "'zzthird'")
    state = expect_corner(app, "the new message counted on the button", True, 1, bottom=False)
    assert abs(float(state["scroll"][0]) - value) < 2, "the view was moved by the new message"
    app.quit()
    app.assert_all_requests_supported()


def test_scroll_down_button_after_switching_chats(app):
    """The button follows the open chat: away from the bottom in one chat,
    another read chat opens at the bottom without it, and the first one
    too, and scrolling up there shows it again."""
    app.wait_until_logged_in()
    app.open_chat(1005)
    expect_corner(app, "Erin's chat at the bottom", False, 0, bottom=True)
    app.action("auto-scroll", "0.5")
    expect_corner(app, "the button above the bottom", True, 0, bottom=False)

    app.open_chat(1002)
    app.wait_for(
        "Bob's chat without the button",
        lambda: (r := history_ids(app, 1002)) and 1 in r[1] and "corner" in r[0]
        and corner(r[0]) == (False, 0, 0) and r,
    )
    app.open_chat(1005)
    app.wait_for(
        "Erin's chat at the bottom again",
        lambda: (r := history_ids(app, 1005)) and 300 in r[1] and at_bottom(r[0])
        and corner(r[0]) == (False, 0, 0) and r,
    )
    app.action("auto-scroll", "0.5")
    expect_corner(app, "the button above the bottom of Erin's chat", True, 0, bottom=False)
    app.quit()
    app.assert_all_requests_supported()


def test_scroll_down_button_is_hidden_in_a_short_chat(app):
    """A chat whose messages fit in the view cannot be scrolled down, so the
    button is not shown, from the moment the chat is opened."""
    app.wait_until_logged_in()
    app.open_chat(1002)
    # Not even while the chat is loading: it would flash up on each opening.
    deadline = time.monotonic() + 3
    seen = []
    while time.monotonic() < deadline:
        s = app.state()
        if s.get("open-chat", [None])[0] == "1002" and "corner" in s:
            seen.append((corner(s), s.get("scroll")))
    assert seen and all(c == (False, 0, 0) for c, _ in seen), f"the button in a chat that fits: {seen}"
    assert float(seen[-1][1][1]) > 0, f"Bob's chat was not laid out: {seen[-1]}"
    app.quit()
    app.assert_all_requests_supported()


def test_scroll_down_button_is_shown_above_the_bottom(app):
    """In a read chat, the scroll-down button is shown whenever the view is
    not at the bottom, as in the official clients, also after the chat was
    opened at the bottom and the button was pressed there. Scrolling to the
    bottom used to leave a flag up when the view was already there, and the
    button then stayed hidden when the user scrolled up."""
    app.wait_until_logged_in()
    app.open_chat(1005)
    app.wait_for(
        "the history of Erin's chat at the bottom",
        lambda: (r := history_ids(app, 1005)) and r[1] and at_bottom(r[0]) and r,
    )
    for attempt in ("after opening", "after pressing the button at the bottom"):
        app.action("auto-scroll", "0.5")
        app.wait_for(
            f"the scroll-down button in the middle of the chat {attempt}",
            lambda: (s := app.state()) and not at_bottom(s) and "corner" in s
            and corner(s) == (True, 0, 0) and s,
        )
        app.action("auto-scroll", "1.0")
        app.wait_for(
            "no scroll-down button at the bottom",
            lambda: (s := app.state()) and at_bottom(s) and "corner" in s
            and corner(s)[0] is False and s,
        )
        app.action("auto-history-action", "('scroll-down', int64 0)")
        app.action("auto-history-action", "('scroll-down', int64 0)")
    app.quit()
    app.assert_all_requests_supported()


def test_shorter_window_keeps_the_bottom(app):
    """A history at its bottom stays there when the view gets shorter, as
    when the on-screen keyboard of a phone opens: the last message used to
    end up behind it."""
    app.wait_until_logged_in()
    app.action("auto-window-size", "(1280, 780)")
    app.open_chat(1005)
    before = app.wait_for(
        "the history of Erin's chat at the bottom",
        lambda: (r := history_ids(app, 1005)) and r[1] and at_bottom(r[0]) and r[0],
    )
    app.action("auto-window-size", "(1280, 450)")
    app.wait_for(
        "the shorter history, still at the bottom",
        lambda: (s := app.state()) and at_bottom(s)
        and float(s["scroll"][1]) < float(before["scroll"][1]) - 100 and s,
    )
    app.quit()
    app.assert_all_requests_supported()


def pinned_bar(app):
    """The pinned message bar of the open chat: (shown, message id, title)."""
    shown, message_id, title = app.state()["pinned"]
    return shown == "true", int(message_id), title


def test_pinned_messages(app):
    """The pinned message bar shows the pinned message above the screen;
    clicking it shows that message and then the next older one, and after
    the oldest one the most recent again. A pinned message is followed with
    updateMessageIsPinned; a chat without pinned messages has no bar."""
    app.wait_until_logged_in()
    app.open_chat(1001)
    app.wait_for(
        "the most recent pinned message in the bar",
        lambda: pinned_bar(app) == (True, 30, "Pinned Message"),
    )
    assert any(
        r["request"]["filter"]["@type"] == "searchMessagesFilterPinned"
        for r in app.requests("searchChatMessages")
    ), "the pinned messages were not asked for"
    app.screenshot("pinned-bar")

    app.action("auto-pinned-bar-click")
    app.wait_for(
        "the history at the pinned message, the older one in the bar",
        lambda: (r := history_ids(app, 1001)) and 30 in r[1]
        and pinned_bar(app) == (True, 5, "Previous Pinned Message"),
    )
    app.action("auto-pinned-bar-click")
    app.wait_for(
        "the history at the oldest pinned message, the most recent one in the bar",
        lambda: (r := history_ids(app, 1001)) and 5 in r[1]
        and pinned_bar(app) == (True, 30, "Pinned Message"),
    )

    # Pinned only for the user, as the dialog does by default in a private
    # chat: the newest pinned message is shown at the bottom.
    app.action("auto-history-action", "('scroll-down', int64 0)")
    app.action("auto-pin", "(int64 50, false, true)")
    app.wait_for(
        "the new pinned message in the bar",
        lambda: pinned_bar(app) == (True, 50, "Pinned Message"),
    )
    pins = app.requests("pinChatMessage")
    assert pins and pins[-1]["request"]["only_for_self"] is True, pins

    app.open_chat(1002)
    app.wait_for("no bar without pinned messages", lambda: pinned_bar(app)[0] is False)
    app.quit()
    app.assert_all_requests_supported()


def test_jump_to_message_and_back_to_the_newest(app):
    """Jumping to an old message (as a reply does) loads the history around
    it; the scroll-down button then re-opens the history at the newest
    message, at the bottom."""
    app.wait_until_logged_in()
    app.open_chat(1005)
    app.wait_for(
        "the history of Erin's chat",
        lambda: (r := history_ids(app, 1005)) and 300 in r[1] and r,
    )

    app.action("auto-history-action", "('jump-to-message', int64 5)")
    app.wait_for(
        "the history anchored at message 5",
        lambda: (r := history_ids(app, 1005)) and r[0]["history"][1] == "5" and 5 in r[1] and r,
    )
    expect_corner(app, "the scroll-down button at the old message", True, 0)

    app.action("auto-history-action", "('scroll-down', int64 0)")
    state, ids = app.wait_for(
        "the history at the newest message",
        lambda: (r := history_ids(app, 1005)) and 300 in r[1] and at_bottom(r[0]) and r,
    )
    assert 5 not in ids, "the old messages are still loaded"
    # Re-opened at the newest message: no anchor
    assert state["history"] == ["true", "0"], state["history"]
    expect_corner(app, "no scroll-down button at the newest message", False, 0, bottom=True)
    app.action("auto-scroll", "0.5")
    expect_corner(app, "the scroll-down button above the newest message", True, 0, bottom=False)
    app.quit()
    app.assert_all_requests_supported()


def corner(state):
    """The corner buttons: (scroll-down shown, its unread count, the unread
    mentions of the mention button, 0 when it is hidden)."""
    shown, unread, mentions = state["corner"]
    return shown == "true", int(unread), int(mentions)


def test_scroll_down_reaches_the_newest_and_reads_the_chat(app):
    """In a chat opened at its unread messages, the scroll-down button
    shows the newest message at the bottom, which is then viewed, so the
    unread count of the button goes away.

    It used to re-open the history at the first unread message, where the
    view already was: the button seemed to do nothing, and the count
    stayed."""
    app.wait_until_logged_in()
    app.open_chat(1004)
    # 100 of 151 messages are unread: the history is anchored at the last
    # read message, 51.
    state, _ = app.wait_for(
        "the history of Dave's chat at the first unread message",
        lambda: (r := history_ids(app, 1004)) and 51 in r[1] and "corner" in r[0] and r,
    )
    assert state["history"] == ["false", "51"], state["history"]
    shown, unread, _ = corner(state)
    assert shown, "the scroll-down button is hidden away from the bottom"
    assert unread > 0, state["corner"]

    app.action("auto-history-action", "('scroll-down', int64 0)")
    state, ids = app.wait_for(
        "the newest message at the bottom",
        lambda: (r := history_ids(app, 1004)) and 151 in r[1] and at_bottom(r[0]) and r,
    )
    assert state["history"] == ["true", "0"], state["history"]

    state = app.wait_for(
        "the chat read, the scroll-down button gone",
        lambda: (s := app.state()) and corner(s) == (False, 0, 0) and s,
    )
    viewed = {i for r in app.requests("viewMessages") for i in r["request"]["message_ids"]}
    assert 151 in viewed, "the newest message was not viewed"
    rows = {r[0]: r[2] for r in app.chat_rows()}
    assert rows["1004"] == "0", rows
    # Read, the button is back without a count above the bottom.
    app.action("auto-scroll", "0.5")
    expect_corner(app, "the scroll-down button above the bottom of the read chat", True, 0, bottom=False)
    app.quit()
    app.assert_all_requests_supported()


def test_mention_button_goes_to_the_unread_mentions(app):
    """A chat with unread mentions shows the mention button with their
    number beside the scroll-down button. It goes to the oldest unread
    mention, which is then read, then to the next one, and is hidden when
    none is left."""
    app.wait_until_logged_in()
    app.open_chat(1006)
    state = app.wait_for(
        "Frank's chat at the bottom with two mentions",
        lambda: (r := history_ids(app, 1006)) and 151 in r[1] and at_bottom(r[0])
        and "corner" in r[0] and corner(r[0])[2] == 2 and r[0],
    )
    assert 10 not in [i for i, _ in state["messages"]], "the old mention is loaded"

    for mention, left in ((10, 1), (100, 0)):
        app.action("auto-history-action", "('scroll-to-mention', int64 0)")
        app.wait_for(
            f"the history at the mention {mention}",
            lambda: (r := history_ids(app, 1006)) and r[0]["history"][1] == str(mention)
            and mention in r[1] and r,
        )
        app.wait_for(
            f"{left} unread mentions left",
            lambda: (s := app.state()) and corner(s)[2] == left and s,
        )

    # The pinned message bar searches the pinned messages of the chat.
    searches = [
        r for r in app.requests("searchChatMessages")
        if r["request"]["filter"]["@type"] != "searchMessagesFilterPinned"
    ]
    assert searches and all(
        r["request"]["filter"]["@type"] == "searchMessagesFilterUnreadMention"
        for r in searches
    ), searches
    app.quit()
    app.assert_all_requests_supported()


def test_search_finds_chats_contacts_and_public_chats(app):
    """The sidebar search asks TDLib for local and server chats, contacts
    and public chats, and lists them by section (c7e6d966).

    The public chats are new to the app: as TDLib does, the fake sends their
    updateUser, updateSupergroup and updateNewChat right before the reply
    that names them, and all of them are listed (the reply used to overtake
    the updates, and a found chat was then left out)."""
    app.wait_until_logged_in()
    app.wait_for("the chats", lambda: len(app.chat_rows()) == 2)
    app.action("auto-search", "'alice'")
    state = app.wait_for(
        "the search results",
        lambda: (s := app.state()) and "#Global" in s.get("search-results", []) and s,
    )
    results = state["search-results"]
    assert "Alice News" in results, results
    assert "Alice Channel" in results, results
    assert "Alice Example" in results, results
    assert "Bob Example" not in results, results
    # Alice's chat is found locally, so the server and contact searches do
    # not list her again; the public chat is in its own section.
    assert results.count("Alice Example") == 1, results
    assert "#Global" in results, results
    assert results.index("#Global") < results.index("Alice News"), results
    for request in ("searchChats", "searchChatsOnServer", "searchContacts", "searchPublicChats"):
        assert app.requests(request), f"{request} was not requested"
        assert app.requests(request)[0]["request"]["query"] == "alice"
    app.quit()
    app.assert_all_requests_supported()


def test_search_finds_chats_in_the_other_layout(app):
    """A query typed in the other keyboard layout finds the chats too:
    "фдшсу" is "alice" typed on the Russian layout. The sidebar search asks
    TDLib for both queries (TDLib itself ignores the case and the diacritics
    but not the layout), and lists a chat once."""
    app.wait_until_logged_in()
    app.wait_for("the chats", lambda: len(app.chat_rows()) == 2)
    app.action("auto-search", "'ФДШСУ'")
    state = app.wait_for(
        "the search results",
        lambda: (s := app.state()) and "Alice Example" in s.get("search-results", []) and s,
    )
    results = state["search-results"]
    assert results.count("Alice Example") == 1, results
    assert "Bob Example" not in results, results
    queries = [r["request"]["query"] for r in app.requests("searchChats")]
    assert "ФДШСУ" in queries and "alice" in queries, queries
    app.quit()
    app.assert_all_requests_supported()


def test_search_opens_the_found_chat(app):
    """A chat found by the search opens with a click or a tap on it, and
    the chat list highlights it once the search is closed.

    On a phone, where the chat list and the chat are not side by side, the
    tap used to only select the chat and go back to the chat list, without
    showing the chat. A contact without a chat yet (a user in the results)
    did nothing at all; now its private chat is created and opened."""
    app.wait_until_logged_in()
    app.wait_for("the chats", lambda: len(app.chat_rows()) == 3)

    def search_and_open(query, name, chat_id, phone):
        app.action("auto-begin-search")
        app.action("auto-search", f"'{query}'")
        app.wait_for(
            f"{name} in the results of {query!r}",
            lambda: name in app.state().get("search-results", []),
        )
        app.action("auto-search-activate", f"'{name}'")
        state = app.wait_for(
            f"chat {chat_id} open",
            lambda: (s := app.state()).get("open-chat", [""])[0] == str(chat_id) and s,
        )
        # The search is closed, the found chat is the selected one, and
        # on a phone the chat is what is shown.
        assert state.get("sidebar-page") == ["chats"], state
        assert state.get("selected-chat") == [str(chat_id)], state
        if phone:
            assert state.get("split") == ["true", "true"], state
        else:
            assert state.get("split", [""])[0] == "false", state
        return state

    app.action("auto-window-size", "(360, 720)")
    app.wait_for("the phone layout", lambda: app.state().get("split", [""])[0] == "true")
    search_and_open("alice", "Alice Example", 1001, phone=True)
    app.screenshot("search-opened-on-a-phone")
    # The Saved Messages are found by their name too.
    search_and_open("saved", "Test User", 137, phone=True)
    # A contact without a chat: its private chat is created and opened.
    search_and_open("dave", "Dave", 1004, phone=True)
    assert [r["request"]["user_id"] for r in app.requests("createPrivateChat")] == [1004]

    # The window is widened once the chat has slid in: GTK warns about
    # a transition of the split view that is cut short by a resize.
    time.sleep(1)
    app.action("auto-window-size", "(1280, 800)")
    app.wait_for("the wide layout", lambda: app.state().get("split", [""])[0] == "false")
    search_and_open("bob", "Bob Example", 1002, phone=False)

    found = [r["request"]["chat_id"] for r in app.requests("addRecentlyFoundChat")]
    assert found == [1001, 137, 1004, 1002], found
    app.quit()
    app.assert_all_requests_supported()


def test_contacts_open_the_chosen_chat(app):
    """A contact chosen in the contacts window opens: the window closes,
    the chat is selected and, on a phone, shown instead of the chat list.
    A contact without a chat gets its private chat created first. As the
    search did, the window only selected the chat, and a phone stayed on
    the chat list."""
    app.wait_until_logged_in()
    app.wait_for("the chats", lambda: len(app.chat_rows()) == 3)

    def choose(name, chat_id, phone):
        app.action("auto-show-contacts")
        app.wait_for(
            f"{name} in the contacts",
            lambda: name in app.state().get("contacts", []),
        )
        app.action("auto-contacts-activate", f"'{name}'")
        state = app.wait_for(
            f"chat {chat_id} open",
            lambda: (s := app.state()).get("open-chat", [""])[0] == str(chat_id) and s,
        )
        assert "contacts" not in state, state
        assert state.get("selected-chat") == [str(chat_id)], state
        if phone:
            assert state.get("split") == ["true", "true"], state
        else:
            assert state.get("split", [""])[0] == "false", state

    app.action("auto-window-size", "(360, 720)")
    app.wait_for("the phone layout", lambda: app.state().get("split", [""])[0] == "true")
    choose("Alice Example", 1001, phone=True)
    choose("Dave Example", 1004, phone=True)
    assert [r["request"]["user_id"] for r in app.requests("createPrivateChat")] == [1004]

    # The window is widened once the chat has slid in: GTK warns about
    # a transition of the split view that is cut short by a resize.
    time.sleep(1)
    app.action("auto-window-size", "(1280, 800)")
    app.wait_for("the wide layout", lambda: app.state().get("split", [""])[0] == "false")
    choose("Bob Example", 1002, phone=False)
    app.quit()
    app.assert_all_requests_supported()


def test_new_group_and_channel(app):
    """A group is created with the chosen contacts and a channel with its
    description, from the dialog of the main menu; each new chat is opened.
    A contact whose privacy settings do not allow it is not added, and the
    app does not fail on it."""
    app.wait_until_logged_in()
    app.wait_for("the chats", lambda: len(app.chat_rows()) == 3)

    app.action("auto-new-chat", "'group'")
    app.wait_for(
        "the contacts in the dialog",
        lambda: app.state().get("new-chat") == ["Group", "members", "true"],
    )
    assert app.requests("getContacts"), "the contacts were not fetched"
    app.action("auto-new-chat-create", "('  Team  ', '', [int64 1002, 1003])")
    state = app.wait_for(
        "the new group opened",
        lambda: (s := app.state()).get("open-chat", [None, None])[1] == "Team"
        and "new-chat" not in s
        and s,
    )
    # Carol's privacy settings keep her out, which the user is told.
    app.wait_for(
        "the toast about Carol",
        lambda: "Carol Example was not added" in "".join(app.state().get("toast", [])),
    )
    created = app.requests("createNewBasicGroupChat")
    assert len(created) == 1, created
    assert created[0]["request"]["title"] == "Team", created
    assert created[0]["request"]["user_ids"] == [1002, 1003], created
    assert any(r[1] == "Team" for r in app.chat_rows()), "the group is not in the chat list"

    app.action("auto-new-chat", "'channel'")
    app.wait_for(
        "the channel dialog",
        lambda: (app.state().get("new-chat") or [None])[:2] == ["Channel", "details"],
    )
    app.action("auto-new-chat-create", "('News', 'What is new', @ax [])")
    app.wait_for(
        "the new channel opened",
        lambda: app.state().get("open-chat", [None, None])[1] == "News",
    )
    created = app.requests("createNewSupergroupChat")
    assert len(created) == 1, created
    request = created[0]["request"]
    assert request["title"] == "News" and request["description"] == "What is new", request
    assert request["is_channel"] is True and request["is_forum"] is False, request

    app.quit()
    app.assert_all_requests_supported()


def test_register_a_new_account(app):
    """A new account is registered with the name typed in (c7e6d966)."""
    app.wait_for("the application on the bus", app._registered)
    app.wait_for(
        "the registration",
        lambda: app.state().get("client-state", [""])[0] == "ClientStateAuth",
    )
    app.action("auto-submit-registration", "('Ada', 'Lovelace')")
    app.wait_for(
        "the session",
        lambda: app.state().get("client-state", [""])[0] == "ClientStateSession",
    )
    request = app.requests("registerUser")[0]["request"]
    assert (request["first_name"], request["last_name"]) == ("Ada", "Lovelace"), request
    app.quit()
    app.assert_all_requests_supported()


def png_file(directory):
    """Writes a small PNG image and returns its path."""
    import struct
    import zlib

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    width, height = 4, 3
    raw = b"".join(b"\x00" + b"\xff\x80\x00" * width for _ in range(height))
    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw))
        + chunk(b"IEND", b"")
    )
    path = pathlib.Path(directory) / "picture.png"
    path.write_bytes(png)
    return path


def test_replies_photos_and_files_are_sent(app):
    """A reply is sent with the message it replies to, and photos and files
    are sent as photos and documents, as any other file (c7e6d966, 1e1e3ad7)."""
    app.wait_until_logged_in()
    app.open_chat(1001)
    app.wait_for("Alice's messages", lambda: len(app.state()["messages"]) == 3)

    app.action("auto-history-action", "('reply', int64 1)")
    app.action("auto-send-text", "'Replying to you'")
    sent = app.wait_for("the reply", lambda: app.requests("sendMessage"))
    reply_to = sent[0]["request"].get("reply_to") or {}
    assert reply_to.get("message_id") == 1, sent[0]["request"]
    app.wait_for(
        "the reply preview",
        lambda: any("Hi, this is Alice" in r for r in app.state()["reply"]),
    )

    picture = png_file(app.out)
    app.action("auto-send-file", f"('{picture}', false)")
    photos = app.wait_for(
        "the photo",
        lambda: [r for r in app.requests("sendMessage")
                 if r["request"]["input_message_content"]["@type"] == "inputMessagePhoto"],
    )
    content = photos[0]["request"]["input_message_content"]
    assert content["photo"]["photo"]["path"] == str(picture), content
    assert (content["photo"]["width"], content["photo"]["height"]) == (4, 3), content

    def documents_of(path):
        return [
            r["request"]["input_message_content"] for r in app.requests("sendMessage")
            if r["request"]["input_message_content"]["@type"] == "inputMessageDocument"
            and r["request"]["input_message_content"]["document"]["document"]["path"] == str(path)
        ]

    app.action("auto-send-file", f"('{picture}', true)")
    content = app.wait_for("the photo as a file", lambda: documents_of(picture))[0]
    assert content["document"]["disable_content_type_detection"] is True, content

    # Any other file is sent as a document, also when not asked "as a file".
    notes = pathlib.Path(app.out) / "notes 137.txt"
    notes.write_text("137")
    app.action("auto-send-file", f"('{notes}', false)")
    content = app.wait_for("the text file", lambda: documents_of(notes))[0]
    assert content["document"]["disable_content_type_detection"] is False, content
    app.wait_for(
        "the sent photo and file in the history",
        lambda: (texts := [t for _, t in app.state()["messages"]])
        and any("picture.png" in t for t in texts) and len(texts) >= 7,
    )
    app.quit()
    app.assert_all_requests_supported()


def test_quits_although_tdlib_hangs_at_exit(app):
    """The teardown of libtdjson can hang the exit of the process; the
    application ends it with _exit after its run, so it quits anyway, with
    its exit code (7679e134)."""
    app.wait_until_logged_in()
    app.wait_for("the chats", lambda: len(app.chat_rows()) == 1)
    app.quit()
    app.assert_all_requests_supported()


def selection(app):
    """The selection of the open chat: whether it is active, and its ids."""
    active, ids = app.state()["selection"]
    return active == "true", [int(i) for i in ids.split(",") if i]


def select(app, *ids):
    """Toggles the messages like a long press or a Ctrl+click does."""
    for id in ids:
        app.action("auto-history-action", f"('toggle-selection', int64 {id})")
    app.wait_for(
        f"messages {ids} selected",
        lambda: set(ids) <= set(selection(app)[1]),
    )


def open_selection_chat(app, chat_id, count):
    app.wait_until_logged_in()
    app.open_chat(chat_id)
    app.wait_for(
        f"the history of chat {chat_id}",
        lambda: len(app.state()["messages"]) == count,
    )


def test_selection_copy_and_reply(app):
    """Selecting messages switches the header and the bottom bar, copying
    puts one line per message on the clipboard, and a single selected message
    shows its text in a selectable text view."""
    open_selection_chat(app, 1001, 4)
    state = app.state()
    assert state["selection"] == ["false", ""], state["selection"]
    assert state["bottom-bar"] == ["composer"], state["bottom-bar"]

    select(app, 1, 2)
    state = app.state()
    assert state["selection"] == ["true", "1,2"], state["selection"]
    assert state["selection-title"] == ["2 selected"], state["selection-title"]
    assert state["bottom-bar"] == ["selection"], state["bottom-bar"]
    # Only a single selected message gets a text view
    assert state["selected-text-view"] == ["0"], state["selected-text-view"]

    # Copy: "[HH:MM] Sender: text", oldest first (the time depends on the
    # time zone)
    (app.out / "copied.txt").unlink(missing_ok=True)
    app.action("auto-copy-selected")
    copied = app.wait_for("copied.txt", lambda: (app.out / "copied.txt").exists() and app.artifact("copied.txt"))
    lines = copied.splitlines()
    assert len(lines) == 2, copied
    # The sender is the chat partner for an incoming and the user for an
    # outgoing message
    assert re.fullmatch(r"\[\d\d:\d\d\] Alice Example: Alice first", lines[0]), lines
    assert re.fullmatch(r"\[\d\d:\d\d\] Test User: Me second", lines[1]), lines
    app.wait_for("the selection to end", lambda: not selection(app)[0])
    assert app.state()["bottom-bar"] == ["composer"]

    # One selected message: its text is selectable
    select(app, 3)
    state = app.state()
    assert state["selection"] == ["true", "3"], state["selection"]
    assert state["selection-title"] == ["1 selected"], state["selection-title"]
    app.wait_for(
        "the text view of the selected message",
        lambda: app.state()["selected-text-view"] == ["1"],
    )

    # Cancel brings the composer back
    app.action("auto-history-action", "('cancel-selection', int64 0)")
    app.wait_for("the composer", lambda: app.state()["bottom-bar"] == ["composer"])
    assert selection(app) == (False, [])
    app.wait_for(
        "the text view to be gone",
        lambda: app.state()["selected-text-view"] == ["0"],
    )

    # Reply: one selected message becomes the reply target, and the
    # selection ends
    select(app, 3)
    app.action("auto-history-action", "('reply-selected', int64 0)")
    app.wait_for("the selection to end", lambda: not selection(app)[0])
    assert app.state()["bottom-bar"] == ["composer"]
    app.action("auto-send-text", "'Replying to the selection'")
    sent = app.wait_for("the reply", lambda: app.requests("sendMessage"))
    reply_to = sent[0]["request"].get("reply_to") or {}
    assert reply_to.get("message_id") == 3, sent[0]["request"]

    app.quit()
    app.assert_all_requests_supported()


def test_reply_with_quote(app):
    """The menu of a message with selected text offers to reply with a quote:
    the composer shows it, the request has it with its position, and the sent
    message shows it. A plain reply to the same message drops the quote."""
    open_selection_chat(app, 1001, 4)
    menu = app.out / "message-menu.png"

    def open_menu(name):
        menu.unlink(missing_ok=True)
        app.action("auto-message-menu", "int64 3")
        image = app.wait_for("the menu", lambda: menu.exists() and menu.read_bytes())
        menu.rename(app.out / f"{name}.png")
        return image

    plain = open_menu("menu-without-selection")
    app.action("auto-select-text", "(int64 3, 6, 11)")
    assert open_menu("menu-with-selection") != plain, "no item for the quote"

    app.action("auto-row-action", "('reply-quote', int64 3)")
    app.wait_for("the reply", lambda: app.state()["action-bar"] == ["Replying(3)"])
    time.sleep(0.5)  # The bar above the composer slides in.
    app.screenshot("reply-with-quote-composer")
    app.action("auto-send-text", "'With a quote'")
    sent = app.wait_for("the message", lambda: app.requests("sendMessage"))
    reply_to = sent[0]["request"]["reply_to"]
    assert reply_to["message_id"] == 3, reply_to
    assert reply_to["quote"]["text"]["text"] == "third", reply_to
    assert reply_to["quote"]["position"] == 6, reply_to
    app.wait_for(
        "the quote in the sent message",
        lambda: any(r.endswith("| third") for r in app.state()["reply"]),
    )
    app.screenshot("reply-with-quote-sent")

    app.action("auto-row-action", "('reply-quote', int64 3)")
    app.action("auto-history-action", "('reply', int64 3)")
    app.action("auto-send-text", "'Without a quote'")
    sent = app.wait_for("the second message", lambda: app.requests("sendMessage")[1:])
    reply_to = sent[0]["request"]["reply_to"]
    assert reply_to["message_id"] == 3 and not reply_to.get("quote"), reply_to

    app.quit()
    app.assert_all_requests_supported()


def test_selection_delete(app):
    """Deleting the selection is one request; deleting for everyone is only
    offered if every selected message allows it."""
    open_selection_chat(app, 1001, 4)

    def delete_options():
        (app.out / "delete-options.txt").unlink(missing_ok=True)
        app.action("auto-delete-options")
        text = app.wait_for(
            "delete-options.txt",
            lambda: (app.out / "delete-options.txt").exists() and app.artifact("delete-options.txt"),
        )
        return dict(line.split("\t") for line in text.splitlines())

    # One message that can't be deleted for everyone forbids it for all
    select(app, 2, 3)
    assert delete_options() == {"me": "true", "everyone": "false"}
    app.action("auto-history-action", "('cancel-selection', int64 0)")
    app.wait_for("the selection to end", lambda: not selection(app)[0])

    select(app, 1, 3)
    assert delete_options() == {"me": "true", "everyone": "true"}
    app.action("auto-delete-selected", "boolean true")
    app.wait_for(
        "the messages to be deleted",
        lambda: sorted(id for id, _ in app.state()["messages"]) == [2, 4],
    )
    request = app.requests("deleteMessages")[0]["request"]
    assert request["message_ids"] == [1, 3], request
    assert request["revoke"] is True, request
    assert request["chat_id"] == 1001, request
    assert not selection(app)[0]

    # Message 2 is not deletable for everyone
    select(app, 2)
    assert delete_options() == {"me": "true", "everyone": "false"}
    app.action("auto-delete-selected", "boolean false")
    app.wait_for(
        "the message to be deleted",
        lambda: sorted(id for id, _ in app.state()["messages"]) == [4],
    )
    request = app.requests("deleteMessages")[1]["request"]
    assert request["message_ids"] == [2], request
    assert request["revoke"] is False, request

    app.quit()
    app.assert_all_requests_supported()


def test_save_to_saved_messages(app):
    """"Save to Saved Messages" of the menu of a message forwards it to the
    chat of the user with themselves, which TDLib is asked for, without a
    selection and without the chat picker."""
    open_selection_chat(app, 1001, 4)
    app.action("auto-history-action", "('save-message', int64 3)")
    requests = app.wait_for("forwardMessages", lambda: app.requests("forwardMessages"))
    request = requests[0]["request"]
    assert request["chat_id"] == 137, request
    assert request["from_chat_id"] == 1001, request
    assert request["message_ids"] == [3], request
    assert request["send_copy"] is False, request
    assert [r["request"]["user_id"] for r in app.requests("createPrivateChat")] == [137]
    assert not selection(app)[0]

    # Once more: the chat is known by now
    app.action("auto-history-action", "('save-message', int64 1)")
    app.wait_for("the second forwardMessages", lambda: len(app.requests("forwardMessages")) == 2)
    assert app.requests("forwardMessages")[1]["request"]["chat_id"] == 137
    assert len(app.requests("createPrivateChat")) == 1

    app.quit()
    app.assert_all_requests_supported()


def test_selection_forward(app):
    """Forwarding sends one forwardMessages request to the picked chat with
    the selected messages, and ends the selection."""
    open_selection_chat(app, 1001, 4)
    select(app, 1, 4)
    app.action("auto-forward-selected", "int64 1002")
    requests = app.wait_for("forwardMessages", lambda: app.requests("forwardMessages"))
    request = requests[0]["request"]
    assert request["chat_id"] == 1002, request
    assert request["from_chat_id"] == 1001, request
    assert request["message_ids"] == [1, 4], request
    assert request["send_copy"] is False, request
    app.wait_for("the selection to end", lambda: not selection(app)[0])

    # The forwarded messages arrive in the target chat
    app.open_chat(1002)
    app.wait_for(
        "the forwarded messages in Bob's chat",
        lambda: len(app.state()["messages"]) == 3,
    )
    texts = [text for _, text in sorted(app.state()["messages"])]
    assert texts[-2:] == ["Alice first", "Me fourth"], texts
    assert not selection(app)[0]

    app.quit()
    app.assert_all_requests_supported()


def test_forum_is_split_into_topics(app):
    app.wait_until_logged_in()
    app.open_chat(-1001370)

    # A forum shows its topics instead of the messages of all of them.
    state = app.wait_for(
        "the topics of the forum",
        lambda: (s := app.state()).get("content-page") == ["topics"]
        and s,
    )
    topics = app.wait_for("the topic list", lambda: topic_rows(app) or None)
    # The pinned topic first, then the topics with the newest messages.
    assert [t[1] for t in topics] == [
        "Announcements",
        "Bug Reports",
        "Off-topic",
        "General",
    ], topics
    assert not app.requests("getChatHistory"), "the messages of the whole forum were loaded"
    assert app.requests("getForumTopics"), "the topics were not requested"
    # The topic in which the user was mentioned is marked, and a topic with
    # a custom emoji as its icon shows it.
    rows = {t[1]: t for t in topics}
    assert rows["Bug Reports"][3] == "1", topics
    assert rows["Off-topic"][4] == "1370004", topics
    assert all(rows[name][4] == "0" for name in ("General", "Bug Reports")), topics
    app.wait_for(
        "the custom emoji of the topic icon",
        lambda: any(
            1370004 in [int(i) for i in r["request"]["custom_emoji_ids"]]
            for r in app.requests("getCustomEmojiStickers")
        ),
    )
    time.sleep(0.5)  # The crossfade from the spinner to the list.
    app.screenshot("forum-topics")

    app.action("auto-open-topic", "int32 3")
    state = app.wait_for(
        "the messages of the topic",
        lambda: (s := app.state()).get("open-topic", [None])[0] == "3"
        and [m[0] for m in s["messages"]] == [5, 3]
        and s,
    )
    assert state["content-page"] == ["history"], state
    history = app.requests("getForumTopicHistory")
    assert history and all(h["request"]["forum_topic_id"] == 3 for h in history), history
    app.screenshot("forum-topic")

    # The other topics are beside the messages: on the left with their names
    # when there is room, as icons at the top on a phone.
    def topics_bar(expected):
        return app.wait_for(
            f"the topics bar {expected}",
            lambda: (s := app.state()).get("topics-bar") == expected and s,
        )

    app.action("auto-window-size", "(1280, 800)")
    topics_bar(["left", "true"])
    time.sleep(0.5)
    app.screenshot("forum-topic-wide")
    app.action("auto-window-size", "(360, 720)")
    topics_bar(["top", "false"])
    time.sleep(0.5)
    app.screenshot("forum-topic-phone")

    # Or where the preferences say.
    app.action("auto-window-size", "(1280, 800)")
    app.action("auto-set-string", "('forum-topics-position', 'top')")
    topics_bar(["top", "true"])
    time.sleep(0.5)
    app.screenshot("forum-topic-wide-top")
    app.action("auto-set-string", "('forum-topics-position', 'hidden')")
    topics_bar(None)
    app.action("auto-set-string", "('forum-topics-position', 'auto')")
    topics_bar(["left", "true"])

    app.action("auto-send-text", "'Thanks for the fix'")
    app.wait_for(
        "the sent message in the topic",
        lambda: any(text == "Thanks for the fix" for _, text in app.state()["messages"]),
    )
    sent = app.requests("sendMessage")
    assert len(sent) == 1, sent
    assert sent[0]["request"]["topic_id"] == {
        "@type": "messageTopicForum",
        "forum_topic_id": 3,
    }, sent[0]["request"]

    # Back to the topic list, and into the General topic.
    app.action("auto-back")
    app.wait_for(
        "the topic list again",
        lambda: (s := app.state()).get("content-page") == ["topics"] and "open-topic" not in s,
    )
    app.action("auto-open-topic", "int32 1")
    app.wait_for(
        "the messages of the General topic",
        lambda: (s := app.state()).get("open-topic", [None])[0] == "1"
        and [m[0] for m in s["messages"]] == [1],
    )

    # A private chat still shows its messages directly.
    app.open_chat(1002)
    app.wait_for(
        "the history of Bob's chat",
        lambda: (s := app.state()).get("open-chat", [None])[0] == "1002"
        and s.get("content-page") == ["history"]
        and [m[0] for m in s["messages"]] == [1],
    )

    app.quit()
    app.assert_all_requests_supported()


def test_avatar_opens_the_profile_of_the_sender(app):
    """A click or a tap on the avatar of a sender in a group opens the
    profile of the user, in their private chat, created first if needed."""
    app.wait_until_logged_in()
    app.open_chat(-1001370)
    app.wait_for("the topic list", lambda: topic_rows(app) or None)
    app.action("auto-open-topic", "int32 3")
    app.wait_for(
        "the messages of the topic",
        lambda: [m[0] for m in app.state()["messages"]] == [5, 3],
    )
    assert "profile" not in app.state()

    # Message 5 is Alice's; message 3, sent by the user, has no avatar.
    app.action("auto-avatar-click", "int64 5")
    state = app.wait_for("Alice's profile", lambda: (s := app.state()).get("profile") and s)
    assert state["profile"] == ["1001"], state
    assert [r["request"]["user_id"] for r in app.requests("createPrivateChat")] == [1001]
    # The forum stays open beneath the profile.
    assert state.get("open-chat", [None])[0] == "-1001370", state
    time.sleep(1)
    app.screenshot("avatar-profile")
    app.quit()
    app.assert_all_requests_supported()


def test_profile_message_block_and_report_spam(app):
    """The profile of another user has a Message button, which opens their
    chat, and a menu that blocks them after a confirmation, unblocks them,
    and reports their chat as spam after a confirmation, with the reason the
    server asks for. The button is not shown in the profile opened from
    that chat."""
    app.wait_until_logged_in()
    app.open_chat(-1001370)
    app.wait_for("the topic list", lambda: topic_rows(app) or None)
    app.action("auto-open-topic", "int32 3")
    app.wait_for(
        "the messages of the topic",
        lambda: [m[0] for m in app.state()["messages"]] == [5, 3],
    )
    app.action("auto-avatar-click", "int64 5")
    state = app.wait_for(
        "Alice's profile",
        lambda: (s := app.state()).get("profile") == ["1001"] and s.get("profile-actions") and s,
    )
    assert state["profile-actions"] == ["message", "block,report-spam"], state
    time.sleep(1)
    app.screenshot("profile-user-actions")

    def actions():
        return app.state().get("profile-actions")

    def answer(heading, response):
        app.wait_for(f"the dialog {heading}", lambda: app.state().get("alert") == [heading])
        app.action("auto-dialog-response", f"'{response}'")

    # Blocking asks first; the menu follows the update of the chat.
    app.action("auto-manage", "('block', '')")
    answer("Block Alice Example?", "block")
    app.wait_for("Alice blocked", lambda: actions() == ["message", "unblock,report-spam"])
    blocked = app.requests("setMessageSenderBlockList")
    assert [r["request"]["sender_id"]["user_id"] for r in blocked] == [1001], blocked
    assert blocked[0]["request"]["block_list"]["@type"] == "blockListMain", blocked
    app.wait_for(
        "the toast", lambda: "Alice Example is blocked" in "".join(app.state().get("toast", []))
    )

    # Unblocking does not ask.
    app.action("auto-manage", "('unblock', '')")
    app.wait_for("Alice unblocked", lambda: actions() == ["message", "block,report-spam"])
    assert app.requests("setMessageSenderBlockList")[-1]["request"]["block_list"] is None

    # A cancelled report sends nothing.
    app.action("auto-manage", "('report-spam', '')")
    answer("Report Spam?", "cancel")
    time.sleep(0.5)
    assert not app.requests("reportChat")

    # The report asks the server, which wants a reason: the user picks Spam.
    app.action("auto-manage", "('report-spam', '')")
    answer("Report Spam?", "report")
    answer("Report", "option-1")
    app.wait_for(
        "the thanks", lambda: "Thank you for your report" in "".join(app.state().get("toast", []))
    )
    reports = [r["request"] for r in app.requests("reportChat")]
    assert [(r["chat_id"], r["option_id"], r["message_ids"]) for r in reports] == [
        (1001, "", []),
        (1001, "c3BhbQ==", []),
    ], reports

    # The Message button opens Alice's chat in place of the profile.
    app.action("auto-manage", "('message', '')")
    app.wait_for(
        "Alice's chat",
        lambda: (s := app.state()).get("open-chat", [None])[0] == "1001" and "profile" not in s,
    )

    # Her profile opened from her chat has no Message button.
    app.action("auto-history-action", "('view-info', int64 0)")
    state = app.wait_for(
        "Alice's profile from her chat",
        lambda: (s := app.state()).get("profile") == ["1001"] and s.get("profile-actions") and s,
    )
    assert state["profile-actions"] == ["", "block,report-spam"], state
    app.quit()
    app.assert_all_requests_supported()


def members(app):
    """The members listed in the open profile: id, role, menu actions."""
    return app.state().get("members", [])


def open_forum_profile(app):
    app.wait_until_logged_in()
    app.open_chat(-1001370)
    app.wait_for("the topic list", lambda: topic_rows(app) or None)
    app.action("auto-history-action", "('view-info', int64 0)")
    return app.wait_for(
        "the members tab",
        lambda: (s := app.state()).get("profile-page") == ["members"] and s.get("members") and s,
    )


def test_group_members_and_management(app):
    """The profile of a group the user owns lists its members first, with
    their roles: the owner makes a member an admin and dismisses them,
    removes a member, searches the members and manages the invite links;
    a member opens their own profile on a click."""
    state = open_forum_profile(app)
    assert state["members"] == [
        ["137", "Owner", ""],
        ["1001", "Member", "promote,remove"],
        ["1002", "Member", "promote,remove"],
    ], state
    assert state["management"] == [
        "Public Link, empty for a private group", "Add Members", "Share Group", "Invite Link",
        "Create New Link", "Approve New Members",
    ], state
    time.sleep(1)
    app.screenshot("group-members")

    app.action("auto-member-action", "(int64 1001, 'promote')")
    app.wait_for(
        "Alice made an admin",
        lambda: ["1001", "Admin", "dismiss,remove"] in members(app),
    )
    status = app.requests("setChatMemberStatus")[-1]["request"]["status"]
    assert status["@type"] == "chatMemberStatusAdministrator", status
    # A new admin cannot make admins of others.
    assert status["rights"]["can_restrict_members"] and not status["rights"]["can_promote_members"]
    app.wait_for(
        "the toast",
        lambda: "Alice Example is now an admin" in "".join(app.state().get("toast", [])),
    )

    app.action("auto-member-action", "(int64 1001, 'dismiss')")
    app.wait_for(
        "Alice dismissed",
        lambda: ["1001", "Member", "promote,remove"] in members(app),
    )
    assert app.requests("setChatMemberStatus")[-1]["request"]["status"]["@type"] == "chatMemberStatusMember"

    app.action("auto-member-action", "(int64 1002, 'remove')")
    app.wait_for("Bob removed", lambda: [m[0] for m in members(app)] == ["137", "1001"])
    banned = app.requests("banChatMember")
    assert [r["request"]["member_id"]["user_id"] for r in banned] == [1002], banned
    # Nobody can do anything with the owner.
    assert app.state()["members"][0] == ["137", "Owner", ""]

    app.action("auto-manage", "('search', 'ali')")
    app.wait_for("the search", lambda: [m[0] for m in members(app)] == ["1001"])
    assert app.requests("getSupergroupMembers")[-1]["request"]["filter"]["query"] == "ali"
    app.action("auto-manage", "('search', '')")
    app.wait_for("all the members", lambda: [m[0] for m in members(app)] == ["137", "1001"])

    # The primary link is made on the first copy, and copied again as is.
    app.action("auto-manage", "('copy-link', '')")
    app.wait_for("the invite link", lambda: app.state().get("invite-link") == ["https://t.me/+fake1"])
    app.action("auto-manage", "('copy-link', '')")
    app.action("auto-manage", "('create-link', '')")
    app.wait_for("a new link", lambda: app.requests("createChatInviteLink"))
    assert len(app.requests("replacePrimaryChatInviteLink")) == 1
    app.action("auto-manage", "('reset-link', '')")
    app.wait_for("the reset link", lambda: app.state().get("invite-link") == ["https://t.me/+fake3"])

    app.action("auto-manage", "('approve', 'true')")
    toggled = app.wait_for(
        "the approval of new members",
        lambda: app.requests("toggleSupergroupJoinByRequest"),
    )
    assert toggled[-1]["request"]["join_by_request"] is True, toggled

    # Alice's profile opens over that of the group.
    app.action("auto-info-activate", "('members', 1)")
    app.wait_for("Alice's profile", lambda: app.state().get("profile") == ["1001"])
    app.quit()
    app.assert_all_requests_supported()


def test_group_members_without_admin_rights(app):
    """A member of a group sees its members and their roles, but can do
    nothing with them, nor with the links of the group."""
    state = open_forum_profile(app)
    assert state["members"] == [
        ["137", "Member", ""],
        ["1001", "Member", ""],
        ["1002", "Member", ""],
    ], state
    assert "Invite Link" not in state.get("management", []), state
    assert "Approve New Members" not in state.get("management", []), state
    time.sleep(1)
    app.screenshot("group-members-of-a-member")
    app.quit()
    app.assert_all_requests_supported()


def test_group_made_public_and_private(app):
    """The owner of a basic group makes it public with a link, which makes
    a supergroup of it, opened in its place, and private again; a taken or a
    wrong link is refused before anything changes."""
    app.wait_until_logged_in()
    app.wait_for("the chats", lambda: len(app.chat_rows()) == 3)
    app.action("auto-new-chat", "'group'")
    app.wait_for(
        "the contacts in the dialog",
        lambda: app.state().get("new-chat") == ["Group", "members", "true"],
    )
    app.action("auto-new-chat-create", "('Team', '', [int64 1002])")
    state = app.wait_for(
        "the new group opened",
        lambda: (s := app.state()).get("open-chat", [None, None])[1] == "Team" and s,
    )
    group_id = int(state["open-chat"][0])

    app.action("auto-history-action", "('view-info', int64 0)")
    state = app.wait_for("the management", lambda: (s := app.state()).get("management") and s)
    assert state["management"][0] == "Public Link, empty for a private group", state
    assert "public-link" not in state, state

    app.action("auto-manage", "('username', 'paperplane')")
    app.wait_for(
        "the taken link refused",
        lambda: "This link is already taken" in "".join(app.state().get("toast", [])),
    )
    app.action("auto-manage", "('username', '@ab')")
    app.wait_for(
        "the short link refused",
        lambda: "5 to 32" in "".join(app.state().get("toast", [])),
    )
    assert not app.requests("upgradeBasicGroupChatToSupergroupChat")
    assert not app.requests("setSupergroupUsername")

    # A link pasted whole is taken as its username.
    app.action("auto-manage", "('username', 'https://t.me/team_chat')")
    state = app.wait_for(
        "the public supergroup",
        lambda: (s := app.state()).get("public-link") == ["team_chat"] and s,
    )
    checks = [r["request"] for r in app.requests("checkChatUsername")]
    assert checks[-1]["username"] == "team_chat" and checks[-1]["chat_id"] == 0, checks
    upgrades = app.requests("upgradeBasicGroupChatToSupergroupChat")
    assert [r["request"]["chat_id"] for r in upgrades] == [group_id], upgrades
    # The supergroup is opened instead of the basic group, with its profile.
    state = app.wait_for(
        "the supergroup opened",
        lambda: (s := app.state()).get("open-chat", [None])[0] not in (None, str(group_id)) and s,
    )
    assert state["open-chat"][1] == "Team", state
    assert state["profile"] == state["open-chat"][:1], state
    time.sleep(1)
    app.screenshot("public-group")

    app.action("auto-manage", "('username', '')")
    app.wait_for("the private group", lambda: "public-link" not in app.state())
    usernames = [r["request"]["username"] for r in app.requests("setSupergroupUsername")]
    assert usernames == ["team_chat", ""], usernames
    app.wait_for(
        "the toast",
        lambda: "The group is now private" in "".join(app.state().get("toast", [])),
    )
    app.quit()
    app.assert_all_requests_supported()


def test_reading_a_topic_resets_its_unread_count(app):
    """The messages viewed in a forum topic are read in the topic, as in the
    official clients: its unread count in the topic list and in the corner
    goes to 0 and stays there when the history is scrolled back. They used
    to be reported without the topic as the source, and TDLib then reads
    the history of the whole chat and leaves the topic unread."""
    app.wait_until_logged_in()
    app.open_chat(-1001370)
    topics = app.wait_for("the topic list", lambda: topic_rows(app) or None)
    assert ["3", "Bug Reports", "1", "1", "0"] in topics, topics

    app.action("auto-open-topic", "int32 3")
    app.wait_for(
        "the topic read",
        lambda: (s := app.state()).get("open-topic", [None])[0] == "3"
        and "corner" in s and corner(s)[1] == 0 and s,
    )
    views = [
        r["request"] for r in app.requests("viewMessages")
        if r["request"]["chat_id"] == -1001370
    ]
    assert views and all(
        v["source"] and v["source"]["@type"] == "messageSourceForumTopicHistory"
        for v in views
    ), views
    app.wait_for(
        "the topic without unread messages and mentions in the list",
        lambda: ["3", "Bug Reports", "0", "0", "0"] in topic_rows(app),
    )
    app.quit()
    app.assert_all_requests_supported()


def test_topic_mentions_are_found_when_the_server_lags(app):
    """A forum whose chat has an unread mention marks the topic of the
    mention even when the server reports no mentions in the topics: TDLib
    replaces a topic with the one the server sends, whose count may lag
    behind, so the chat showed the mention and none of its topics did."""
    app.wait_until_logged_in()
    app.open_chat(-1001370)
    app.wait_for(
        "the topic of the mention marked",
        lambda: ["3", "Bug Reports", "1", "1", "0"] in topic_rows(app),
    )
    rows = topic_rows(app)
    assert all(t[3] == "0" for t in rows if t[0] != "3"), rows
    searches = [
        r["request"] for r in app.requests("searchChatMessages")
        if r["request"]["filter"]["@type"] == "searchMessagesFilterUnreadMention"
    ]
    assert searches and not searches[0]["topic_id"], searches

    # Reading the mention in the topic unmarks it.
    app.action("auto-open-topic", "int32 3")
    app.wait_for(
        "the topic without mentions in the list",
        lambda: ["3", "Bug Reports", "0", "0", "0"] in topic_rows(app),
    )
    app.quit()
    app.assert_all_requests_supported()


def folder_rows(app):
    """The chat lists (main, the folders by id, archive) with the counter
    each shows and the ids of its rows that show a badge."""
    path = app.out / "folders.txt"
    path.unlink(missing_ok=True)
    app.action("auto-list-folders")
    app.wait_for("folders.txt", path.exists, 5)
    lists = {}
    for line in path.read_text().splitlines():
        kind, title, counter, chats = line.split("\t")
        lists[kind] = (title, int(counter), sorted(int(c) for c in chats.split(",") if c))
    return lists


def assert_counters_explained_by_rows(app):
    """What a chat list shows as its counter is the number of its rows that
    show a badge."""
    lists = folder_rows(app)
    for kind, (title, counter, chats) in lists.items():
        assert counter == len(chats), (
            f"the list {kind} {title!r} shows {counter}, but {len(chats)} of its rows "
            f"have a badge: {chats}"
        )
    return lists


def unread_of(app, chat_id):
    return next((int(row[2]) for row in app.chat_rows() if row[0] == str(chat_id)), None)


def test_folder_counter_is_explained_by_its_rows(app):
    """The counter of a chat folder is the number of its chats that show a
    badge. It used to be the count of TDLib, which counts a forum by the
    unread count of the chat, while the row of a forum shows the unread
    messages of its topics: a folder with a forum whose topics were all read
    showed a counter and no chat with a badge."""
    app.wait_until_logged_in()
    app.wait_for(
        "the folders with their chats",
        lambda: (l := folder_rows(app)).keys() >= {"main", "2", "3"} and l,
    )
    # TDLib counts 2 unread messages in the forum, and its topics have none.
    assert any(
        r["request"]["chat_id"] == -1001370 for r in app.wait_for(
            "the topics of the forum asked for", lambda: app.requests("getForumTopics"),
        )
    )
    app.wait_for("the forum without unread messages", lambda: unread_of(app, -1001370) == 0)
    lists = assert_counters_explained_by_rows(app)
    assert lists["2"] == ("Work", 0, []), lists
    assert lists["3"] == ("Friends", 1, [1003]), lists
    assert lists["main"][1:] == (1, [1003]), lists
    app.screenshot("folders")

    # Reading the chat takes it out of the counters.
    app.open_chat(1003)
    app.wait_for("Carol's chat read", lambda: unread_of(app, 1003) == 0)
    lists = assert_counters_explained_by_rows(app)
    assert lists["3"] == ("Friends", 0, []) and lists["main"][1:] == (0, []), lists
    app.quit()
    app.assert_all_requests_supported()


def test_arrows_move_between_folders_and_chats(app):
    """The arrows move along the folders, which shows them, go from the
    folders to the chats and back as they lie on the screen, and move along
    the chats without opening them: with the folders above the chats, then
    on their left."""
    app.wait_until_logged_in()
    app.wait_for(
        "the folders with their chats",
        lambda: (l := folder_rows(app)).keys() >= {"main", "2", "3"} and l,
    )
    main = folder_rows(app)["main"][0]

    def press(keys, focus, folder):
        """Presses the keys and waits for the focus and the shown folder."""
        app.hotkey(keys)

        def moved():
            state = app.state()
            now = (state.get("sidebar-focus"), state.get("selected-folder"))
            return now == ([focus[0], str(focus[1])], [folder])

        app.wait_for(f"{focus} of {folder} after {keys}", moved, 5)

    def walk(previous, following, to_chats, to_folders):
        press(following, ("folder", "Work"), "Work")
        press(following, ("folder", "Friends"), "Friends")
        # There is no folder after the last one.
        press(following, ("folder", "Friends"), "Friends")
        press(previous, ("folder", "Work"), "Work")
        press(to_chats, ("chat", -1001370), "Work")
        press("Down", ("chat", 1002), "Work")
        press("Down", ("chat", 1002), "Work")
        press("Up", ("chat", -1001370), "Work")
        press(to_folders, ("folder", "Work"), "Work")
        press(previous, ("folder", main), main)
        press(previous, ("folder", main), main)

    # The folders are above: the first chat has the focus, Up goes to them.
    app.action("auto-focus-chat-list")
    app.wait_for(
        "the focus in the chats", lambda: app.state().get("sidebar-focus", [None])[0] == "chat"
    )
    press("Up", ("folder", main), main)
    walk("Left", "Right", "Down", "Up")
    app.screenshot("arrows-folders-above")

    app.action("auto-set-string", "('chat-folders-position', 'left')")
    app.action("auto-focus-chat-list")
    app.wait_for(
        "the focus in the chats", lambda: app.state().get("sidebar-focus", [None])[0] == "chat"
    )
    press("Left", ("folder", main), main)
    walk("Up", "Down", "Right", "Left")
    app.screenshot("arrows-folders-on-the-left")

    assert "open-chat" not in app.state(), "an arrow opened a chat"
    app.assert_all_requests_supported()
    app.quit()


def test_forum_badge_is_the_sum_of_its_topics(app):
    """The row of a forum shows the unread messages of its topics, also when
    TDLib counts none in the chat. TDLib tells the end of the topics only
    with an empty page, which the app never asked for unless TDLib counted
    unread messages in the chat: the forum stayed without a badge while a
    topic had one."""
    app.wait_until_logged_in()
    assert unread_of(app, -1001370) in (None, 0)
    app.open_chat(-1001370)
    topics = app.wait_for("the topic list", lambda: topic_rows(app) or None)
    assert ["3", "Bug Reports", "1", "0", "0"] in topics, topics
    app.wait_for("the badge of the forum", lambda: unread_of(app, -1001370) == 1)
    assert_counters_explained_by_rows(app)

    # Reading the topic clears the badge of the forum too.
    app.action("auto-open-topic", "int32 3")
    app.wait_for(
        "the topic read", lambda: ["3", "Bug Reports", "0", "0", "0"] in topic_rows(app),
    )
    app.wait_for("the forum without a badge", lambda: unread_of(app, -1001370) == 0)
    assert_counters_explained_by_rows(app)
    app.quit()
    app.assert_all_requests_supported()


def test_forum_badge_survives_a_failed_topic_load(app):
    """A forum whose topics were all read loses the badge of the unread
    count that TDLib keeps for the chat, also when loading the topics fails
    at first ("Too Many Requests" of a flood wait): the app tries again. It
    used to give up, and the forum kept a badge that no topic explained."""
    app.wait_until_logged_in()
    app.wait_for(
        "the topics asked for again after the error",
        lambda: len(app.requests("getForumTopics")) >= 2,
    )
    app.wait_for("the forum without a badge", lambda: unread_of(app, -1001370) == 0)
    assert_counters_explained_by_rows(app)
    app.open_chat(-1001370)
    topics = app.wait_for("the topic list", lambda: topic_rows(app) or None)
    assert all(t[2] == "0" for t in topics), topics
    app.quit()


def test_forum_topics_load_without_a_request_per_topic(app):
    """Loading the topics of a forum asks for its pages and not for every
    topic. TDLib announces each topic of a page with updateForumTopic before
    it answers, and the app fetched every topic it did not know yet again:
    a burst of requests that Telegram answers with flood waits."""
    app.wait_until_logged_in()
    app.open_chat(-1001370)
    app.wait_for("the topic list", lambda: len(topic_rows(app)) == 4)
    time.sleep(1)
    single = [r["request"]["forum_topic_id"] for r in app.requests("getForumTopic")]
    assert not single, f"topics fetched one by one: {single}"
    # One page has all the topics the forum counts: no page is asked for
    # only to learn that the topics have ended.
    pages = app.requests("getForumTopics")
    assert len(pages) == 1, pages
    app.quit()
    app.assert_all_requests_supported()


def topic_rows(app):
    """The topics of the open forum (id, name, unread, unread mentions, custom
    emoji of the icon), from state.txt."""
    path = app.out / "state.txt"
    path.unlink(missing_ok=True)
    app.action("auto-state")
    text = app.wait_for("state.txt", lambda: path.exists() and path.read_text(), 5)
    return [l.split("\t")[1:] for l in text.splitlines() if l.startswith("topic\t")]


def test_profile_shared_media_jumps_to_the_message(app):
    """The profile lists the shared media, files, links and voice messages of
    the chat in tabs, also at the width of a phone, and activating one shows
    it in the chat history."""
    app.wait_until_logged_in()
    app.open_chat(1006)
    app.wait_for(
        "the history of Frank's chat",
        lambda: (r := history_ids(app, 1006)) and 133 in r[1] and r,
    )

    app.action("auto-history-action", "('view-info', int64 0)")
    filters = app.wait_for(
        "the shared media searches",
        lambda: (
            f := {r["request"]["filter"]["@type"] for r in app.requests("searchChatMessages")}
        ) >= {
            "searchMessagesFilterPhotoAndVideo",
            "searchMessagesFilterDocument",
            "searchMessagesFilterUrl",
            "searchMessagesFilterVoiceNote",
            "searchMessagesFilterAudio",
        } and f,
    )
    assert filters, filters
    # Let the tiles download their thumbnails before the screenshots.
    time.sleep(1)
    app.screenshot("profile-desktop")

    # The newest photo is message 132.
    app.action("auto-info-activate", "('media', 0)")
    app.wait_for(
        "the history anchored at the photo",
        lambda: (r := history_ids(app, 1006)) and r[0]["history"][1] == "132" and 132 in r[1] and r,
    )

    # On a phone: the chat, then its profile, as a bottom sheet.
    app.action("auto-window-size", "(360, 720)")
    time.sleep(1)
    app.open_chat(1006)
    time.sleep(1)
    app.action("auto-history-action", "('view-info', int64 0)")
    time.sleep(1.5)
    app.screenshot("profile-phone")
    # Index -1 only shows the tab.
    app.action("auto-info-activate", "('files', -1)")
    time.sleep(0.5)
    app.screenshot("profile-phone-files")

    # The newest file is the slides, message 127.
    app.action("auto-info-activate", "('files', 0)")
    app.wait_for(
        "the history anchored at the file",
        lambda: (r := history_ids(app, 1006)) and r[0]["history"][1] == "127" and 127 in r[1] and r,
    )
    time.sleep(1)
    app.screenshot("profile-phone-jumped")
    # The file is in view, not pushed out by the photos below it.
    state = app.state()
    assert not at_bottom(state), f"the history is at the bottom: {state['scroll']}"
    app.quit()
    app.assert_all_requests_supported()


def test_gifts_in_the_chat_and_the_profile(app):
    """Gifts are cards in the chat history, and the profile of a user has a
    tab with the gifts they received, loaded page by page; a click on a gift
    shows its details. A user without gifts has no such tab."""
    app.wait_until_logged_in()
    app.open_chat(1006)

    def lines(kind):
        path = app.out / "state.txt"
        path.unlink(missing_ok=True)
        app.action("auto-state")
        text = app.wait_for("state.txt", lambda: path.exists() and path.read_text(), 5)
        return [l.split("\t")[1:] for l in text.splitlines() if l.split("\t")[0] == kind]

    shown = app.wait_for(
        "the gifts of the chat", lambda: len(g := lines("message-gift")) == 3 and g
    )
    assert dict(shown) == {
        "1": "<b>Gift</b>|137 Stars||Happy birthday &amp; &lt;cheers&gt;!",
        "2": "<b>Desk Calendar #137</b>|Golden Hour",
        "3": "<b>Telegram Premium</b>|3 months",
    }, shown
    time.sleep(1)
    app.screenshot("gifts-chat")

    # High enough for the first page to leave room, so that the next is loaded.
    app.action("auto-window-size", "(1000, 780)")
    time.sleep(1)
    app.action("auto-history-action", "('view-info', int64 0)")
    app.wait_for("the tab of the gifts", lambda: lines("profile-page") == [["gifts"]])
    # The fake answers with four gifts at a time.
    gifts = app.wait_for("all the gifts", lambda: len(g := lines("gift")) == 7 and g)
    assert gifts[:4] == [
        ["Desk Calendar #42", "Golden Hour"],
        ["Gift", "137 Stars"],
        ["Gift", "25 Stars"],
        ["Gift", "Refunded"],
    ], gifts
    offsets = [r["request"]["offset"] for r in app.requests("getReceivedGifts")]
    assert offsets == ["", "4"], offsets
    time.sleep(1)
    app.screenshot("gifts-profile")

    app.action("auto-info-activate", "('gifts', 0)")
    details = app.wait_for("the details of the gift", lambda: lines("gift-details"))
    assert details == [["Desk Calendar #42"]], details
    time.sleep(1)
    app.screenshot("gifts-details")

    # On a phone.
    app.action("auto-window-size", "(360, 720)")
    time.sleep(1)
    app.screenshot("gifts-details-phone")

    # A user without gifts.
    app.open_chat(1001)
    time.sleep(1)
    app.action("auto-history-action", "('view-info', int64 0)")
    app.wait_for("the profile of Alice", lambda: lines("profile") == [["1001"]])
    app.wait_for("the gifts of Alice", lambda: len(app.requests("getReceivedGifts")) == 3)
    time.sleep(0.5)
    assert lines("gift") == [] and lines("profile-page") != [["gifts"]]
    app.quit()
    app.assert_all_requests_supported()


def edit_history(app, message_id):
    """The (text, time) of the versions that the edit history dialog of a
    shown message lists."""
    path = app.out / "edit-history.txt"
    path.unlink(missing_ok=True)
    app.action("auto-edit-history", f"int64 {message_id}")
    text = app.wait_for("edit-history.txt", lambda: path.exists() and path.read_text(), 10)
    return [tuple(line.split("\t", 1)) for line in text.splitlines()]


def open_archive_chat(app, count):
    app.wait_until_logged_in()
    # The setting lives in memory (GSETTINGS_BACKEND=memory), so it is set
    # again after every start, before the history is loaded.
    app.action("auto-set-boolean", "('keep-deleted-messages', true)")
    app.open_chat(1001)
    return app.wait_for(
        "the history of Alice's chat",
        lambda: (s := app.state()).get("open-chat", [None])[0] == "1001"
        and len(s["messages"]) >= count
        and s,
    )


def test_deleted_and_edited_messages_are_kept(app):
    """With keep-deleted-messages on, a message deleted by the other side
    stays in the chat, marked as deleted, an edited one keeps its earlier
    version, and both survive a restart; what the user deletes is gone."""
    open_archive_chat(app, 3)

    # Alice edits her first message.
    app.action("auto-send-text", "'edit please'")
    state = app.wait_for(
        "the edit of message 1",
        lambda: (s := app.state())["archive"].get(1, ("", ""))[1] == "edited" and s,
    )
    assert (1, "Alice first, edited") in state["messages"], state["messages"]

    # Alice deletes her third message: it stays, marked as deleted.
    app.action("auto-send-text", "'delete please'")
    state = app.wait_for(
        "message 3 marked as deleted",
        lambda: (s := app.state())["archive"].get(3, ("", ""))[0] == "deleted" and s,
    )
    assert (3, "Alice third") in state["messages"], state["messages"]
    assert state["deleted-rows"] == ["1"], state.get("deleted-rows")
    assert app.requests("deleteMessages") == [], "the app deleted something itself"
    # Before the edit history dialog, which would still fade out in it
    app.screenshot("deleted-and-edited")

    versions = app.wait_for(
        "both versions in the edit history",
        lambda: (v := edit_history(app, 1)) and len(v) == 2 and v,
    )
    assert [text for text, _ in versions] == ["Alice first", "Alice first, edited"], versions
    assert versions[1][1].startswith("Current version"), versions

    # What the user deletes is removed, as without the archive.
    select(app, 2)
    app.action("auto-delete-selected", "false")
    app.wait_for(
        "message 2 removed",
        lambda: 2 not in [id_ for id_, _ in app.state()["messages"]],
    )
    assert app.requests("deleteMessages")[0]["request"]["message_ids"] == [2]

    # After a restart, the server has neither message 2 nor 3; the archive
    # still shows 3 as deleted, and the earlier version of 1.
    app.quit()
    app.restart(SCENARIOS / "archive-after-restart.json")
    state = open_archive_chat(app, 2)
    ids = [id_ for id_, _ in state["messages"]]
    assert 3 in ids and 2 not in ids, state["messages"]
    assert state["archive"][3][0] == "deleted", state["archive"]
    assert state["archive"][1] == ("-", "edited"), state["archive"]
    app.screenshot("after-restart")
    versions = edit_history(app, 1)
    assert [text for text, _ in versions] == ["Alice first", "Alice first, edited"], versions

    app.quit()
    app.assert_all_requests_supported()


def test_auto_delete_notice_above_the_composer(app):
    app.wait_until_logged_in()
    app.wait_for("both chats", lambda: (r := app.chat_rows()) and len(r) == 2 and r)

    app.open_chat(1001)
    state = app.wait_for(
        "the auto-delete notice in Alice's chat",
        lambda: (s := app.state()).get("open-chat", [None])[0] == "1001"
        and len(s["messages"]) == 2
        and s.get("auto-delete-notice")
        and s,
    )
    assert state["auto-delete-notice"] == [
        "New messages are deleted automatically after 1 day"
    ], state["auto-delete-notice"]
    app.screenshot("auto-delete")

    # Bob's chat keeps its messages, so it has no notice.
    app.open_chat(1002)
    state = app.wait_for(
        "Bob's chat",
        lambda: (s := app.state()).get("open-chat", [None])[0] == "1002" and s,
    )
    assert "auto-delete-notice" not in state, state["auto-delete-notice"]


def test_keep_history_keeps_auto_deleted_messages(app):
    """The "Keep history" switch next to the auto-delete notice keeps the
    messages of the chat when they are deleted automatically, without the
    keep-deleted-messages setting, and changes the notice."""
    app.wait_until_logged_in()
    app.open_chat(1001)
    state = app.wait_for(
        "the switch in Alice's chat",
        lambda: (s := app.state()).get("open-chat", [None])[0] == "1001"
        and len(s["messages"]) == 2
        and s.get("keep-history-switch")
        and s,
    )
    assert state["keep-history-switch"] == ["false"], state["keep-history-switch"]

    app.action("auto-keep-history", "true")
    state = app.wait_for(
        "the switch on",
        lambda: (s := app.state()).get("keep-history-switch") == ["true"] and s,
    )
    assert state["auto-delete-notice"] == [
        "Messages are set to auto-delete after 1 day, "
        "but their history is kept on this device"
    ], state["auto-delete-notice"]
    # The messages already shown are archived too.
    app.wait_for("the loaded messages", lambda: app.requests("getMessages"))
    app.screenshot("keep-history")

    # Message 1 is deleted automatically: it stays, marked as deleted.
    app.action("auto-send-text", "'time is up'")
    state = app.wait_for(
        "message 1 marked as deleted",
        lambda: (s := app.state())["archive"].get(1, ("", ""))[0] == "deleted" and s,
    )
    assert (1, "Let's keep this chat tidy") in state["messages"], state["messages"]

    app.action("auto-keep-history", "false")
    state = app.wait_for(
        "the switch off",
        lambda: (s := app.state()).get("keep-history-switch") == ["false"] and s,
    )
    assert state["auto-delete-notice"] == [
        "New messages are deleted automatically after 1 day"
    ], state["auto-delete-notice"]

    app.quit()
    app.assert_all_requests_supported()


# --- the MCP server --------------------------------------------------------

MCP_TOKEN = "ppmcp_" + "0" * 61 + "137"


class McpClient:
    """An MCP client: `paper-plane --mcp` with the token, spoken to over its
    stdio, as an AI assistant does."""

    def __init__(self, app, token=MCP_TOKEN, env=None):
        environment = dict(app.env, PAPER_PLANE_MCP_TOKEN=token, **(env or {}))
        self.process = subprocess.Popen(
            [app.args.app, "--mcp"], env=environment,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        self.buffer = b""
        self.next_id = 1
        self.notifications = []

    def send(self, message):
        self.process.stdin.write((json.dumps(message) + "\n").encode())
        self.process.stdin.flush()

    def read_message(self, timeout):
        """The next message, or None at the end of the output."""
        deadline = time.monotonic() + timeout
        selector = selectors.DefaultSelector()
        selector.register(self.process.stdout, selectors.EVENT_READ)
        while b"\n" not in self.buffer:
            left = deadline - time.monotonic()
            if left <= 0:
                raise Failure("timed out waiting for the MCP server")
            if selector.select(left):
                chunk = os.read(self.process.stdout.fileno(), 65536)
                if not chunk:
                    return None
                self.buffer += chunk
        line, self.buffer = self.buffer.split(b"\n", 1)
        return json.loads(line)

    def request(self, method, params=None, timeout=60):
        id_ = self.next_id
        self.next_id += 1
        self.send({"jsonrpc": "2.0", "id": id_, "method": method, "params": params or {}})
        while True:
            message = self.read_message(timeout)
            if message is None:
                stderr = self.read_stderr()
                raise Failure(f"the MCP bridge closed the connection: {stderr.strip()}")
            if message.get("id") == id_:
                return message
            self.notifications.append(message)

    def read_stderr(self, timeout=5):
        """What the bridge wrote to stderr so far. Not until its end: the
        application started by the bridge inherits it and keeps it open."""
        selector = selectors.DefaultSelector()
        selector.register(self.process.stderr, selectors.EVENT_READ)
        output = b""
        deadline = time.monotonic() + timeout
        while (left := deadline - time.monotonic()) > 0 and selector.select(min(left, 0.5)):
            chunk = os.read(self.process.stderr.fileno(), 65536)
            if not chunk:
                break
            output += chunk
        return output.decode(errors="replace")

    def initialize(self):
        response = self.request("initialize", {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "e2e", "version": "1"},
        })
        assert "result" in response, response
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        return response["result"]

    def call(self, name, arguments=None, error=False):
        """The structured result of a tool, or its error text with error."""
        result = self.request("tools/call", {"name": name, "arguments": arguments or {}})["result"]
        if error:
            assert result.get("isError"), f"{name} did not fail: {result}"
            return result["content"][0]["text"]
        assert not result.get("isError"), f"{name} failed: {result['content'][0]['text']}"
        return result["structuredContent"]

    def wait_for_end(self, timeout=10):
        """Waits until the server closes the connection."""
        while self.read_message(timeout) is not None:
            pass
        self.process.wait(timeout)

    def close(self):
        if self.process.poll() is None:
            self.process.stdin.close()
            try:
                self.process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.process.kill()
                raise Failure("the MCP bridge did not exit with its client")


class Pid:
    """A process the test did not start, for App: the application that the
    MCP bridge started without a window."""

    def __init__(self, pid):
        self.pid = pid
        self.returncode = None

    def poll(self):
        if self.returncode is None and not self._running():
            self.returncode = 0
        return self.returncode

    def _running(self):
        # Gone, or a zombie: the bridge that started it does not wait for
        # it, so once the bridge is gone the process is the child of PID 1,
        # which does not reap it in the container of the CI.
        try:
            stat = pathlib.Path(f"/proc/{self.pid}/stat").read_text()
        except (FileNotFoundError, ProcessLookupError):
            return False
        return stat.rsplit(")", 1)[1].split()[0] not in ("Z", "X")

    def wait(self, timeout=None):
        deadline = time.monotonic() + (timeout or 20)
        while self.poll() is None:
            if time.monotonic() > deadline:
                raise subprocess.TimeoutExpired(f"pid {self.pid}", timeout)
            time.sleep(0.1)
        return self.returncode

    def kill(self):
        try:
            os.kill(self.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass

    def send_signal(self, signum):
        os.kill(self.pid, signum)


def bus_pid():
    """The process that owns the name of the application on the bus."""
    result = subprocess.run(
        ["gdbus", "call", "--session", "--dest", "org.freedesktop.DBus",
         "--object-path", "/org/freedesktop/DBus",
         "--method", "org.freedesktop.DBus.GetConnectionUnixProcessID", APP_ID],
        capture_output=True, text=True, timeout=30,
    )
    match = re.search(r"uint32 (\d+)", result.stdout)
    return int(match.group(1)) if match else None


def gsettings_set(app, key, value):
    subprocess.run(
        ["gsettings", "set", APP_ID, key, value], env=app.env, check=True, timeout=30
    )


def test_mcp_server_with_and_without_the_window(app):
    """The MCP server, with Paper Plane open, and started by the bridge
    without a window; tokens, the two modes, own messages only."""
    with_mcp_settings(app, mcp_server_with_and_without_the_window)


def test_mcp_tools(app):
    """The tools of the MCP server: folders, topics, unread messages, search,
    files in both directions, and what writes besides messages."""
    with_mcp_settings(app, mcp_tools)


def with_mcp_settings(app, check):
    """Runs check(app, runtime) with settings and a runtime directory that
    the application shares with the bridge."""
    # Settings shared with the bridge, a process of its own: a key file
    # instead of the memory backend, with the server on and one client.
    app.process.kill()
    app.process.wait()
    app.env["GSETTINGS_BACKEND"] = "keyfile"
    # A runtime directory of its own, so the socket is not the one of a
    # Paper Plane running on the desktop.
    # Short, since a Unix socket path has at most 107 bytes, and apart from
    # the profile, whose copy cannot hold a socket.
    runtime = pathlib.Path(tempfile.mkdtemp(prefix="pp-rt-", dir="/tmp"))
    app.env["XDG_RUNTIME_DIR"] = str(runtime)
    try:
        check(app, runtime)
    finally:
        if app.process.poll() is None:
            app.process.kill()
            app.process.wait()
        shutil.rmtree(runtime, ignore_errors=True)


def start_with_mcp(app):
    """Restarts the application with the server on and one client, whose
    setting is returned."""
    keyfile = app.root / "config" / "glib-2.0" / "settings" / "keyfile"
    keyfile.parent.mkdir(parents=True, exist_ok=True)
    token_hash = hashlib.sha256(MCP_TOKEN.encode()).hexdigest()
    clients = f"[('e2e', '{token_hash}', int64 137)]"
    keyfile.write_text(
        f"[app/drey/paper-plane]\nmcp-mode='read-write'\nmcp-clients={clients}\n"
    )
    app.restart(app.env["FAKE_TDJSON_SCENARIO"])
    app.wait_until_logged_in()
    return clients


def mcp_tools(app, runtime):
    start_with_mcp(app)
    app.wait_for("the socket", (runtime / "paper-plane" / f"mcp-{APP_ID}.sock").exists)
    mcp = McpClient(app)
    mcp.initialize()
    forum, bob, carol = -1001370, 1002, 1003

    def ids(messages):
        return [m["id"] for m in messages]

    # Folders, and the chat list page by page
    folders = mcp.call("list_folders")["folders"]
    assert [(f["folder_id"], f["name"]) for f in folders] == [(2, "Work"), (3, "Friends")], folders
    assert folders[0]["included_chat_ids"] == [forum, bob], folders
    assert folders[0]["includes"] == ["bots"] and folders[0]["excludes"] == ["archived"], folders
    work = mcp.call("list_chats", {"folder_id": 2})
    assert ids(work["chats"]) == [forum, bob] and work["next_offset"] is None, work
    assert work["chats"][1]["folder_ids"] == [2], work
    assert "no folder 137" in mcp.call("list_chats", {"folder_id": 137}, error=True)
    page = mcp.call("list_chats", {"limit": 2})
    assert ids(page["chats"]) == [forum, bob] and page["next_offset"] == 2, page
    page = mcp.call("list_chats", {"limit": 2, "offset": 2})
    assert ids(page["chats"]) == [carol] and page["next_offset"] is None, page

    # Topics and their messages
    page = mcp.call("list_topics", {"chat_id": forum, "limit": 2})
    topics = page["topics"]
    while page["next_offset"]:
        page = mcp.call(
            "list_topics", {"chat_id": forum, "limit": 2, "offset": page["next_offset"]}
        )
        topics += page["topics"]
    assert sorted(t["topic_id"] for t in topics) == [1, 2, 3], topics
    page = mcp.call("read_messages", {"chat_id": forum, "topic_id": 3, "limit": 1})
    assert ids(page["messages"]) == [4] and page["next_from_message_id"] == 4, page
    page = mcp.call("read_messages", {"chat_id": forum, "topic_id": 3, "from_message_id": 4})
    assert ids(page["messages"]) == [3] and page["next_from_message_id"] is None, page

    # Times: all but the first messages are of 2026-11-19 (UTC).
    old = mcp.call("read_messages", {"chat_id": bob, "before": "2026-11-15"})
    assert ids(old["messages"]) == [1], old
    new = mcp.call("read_messages", {"chat_id": bob, "after": "2026-11-15T00:00:00Z"})
    assert ids(new["messages"]) == [5, 4, 3, 2], new
    assert "after must be" in mcp.call(
        "read_messages", {"chat_id": bob, "after": "yesterday"}, error=True
    )

    # What is unread, for a forum by topic; reading it does not mark it.
    app.wait_for(
        "both unread chats", lambda: mcp.call("read_unread")["unread_chat_count"] == 2
    )
    unread = mcp.call("read_unread")["chats"]
    assert ids(unread) == [forum, carol], unread
    assert [t["topic_id"] for t in unread[0]["topics"]] == [3], unread
    assert ids(unread[0]["topics"][0]["messages"]) == [4], unread
    assert ids(unread[1]["messages"]) == [2], unread
    assert ids(mcp.call("read_unread", {"folder_id": 3})["chats"]) == [carol]
    assert not app.requests("viewMessages"), "reading marked messages as read"

    # Search, in a chat and in all of them
    photos = mcp.call("search_messages", {"chat_id": bob, "kind": "photo"})["messages"]
    assert ids(photos) == [2], photos
    found = mcp.call("search_messages", {"chat_id": bob, "query": "hello", "after": "2026-11-15"})
    assert found["messages"] == [], found
    found = mcp.call("search_all_messages", {"query": "report"})["messages"]
    assert [(m["chat_id"], m["id"]) for m in found] == [(carol, 2), (forum, 3), (bob, 4)], found
    assert found[0]["chat_title"] == "Carol Example", found
    found = mcp.call("search_all_messages", {"query": "report", "folder_id": 3})["messages"]
    assert [m["chat_id"] for m in found] == [carol], found
    linked = mcp.call("get_message", {"link": f"https://t.me/c/{bob}/4"})
    assert linked["media"]["file_name"] == "report-137.pdf", linked

    # Files: down, to look at, and voice messages as text
    result = mcp.request("tools/call", {
        "name": "download_file", "arguments": {"chat_id": bob, "message_id": 2, "view": True},
    })["result"]
    downloaded = result["structuredContent"]
    photo = pathlib.Path(downloaded["path"]).read_bytes()
    assert downloaded["completed"] and photo.startswith(b"\x89PNG"), downloaded
    image = result["content"][1]
    assert (image["type"], image["mimeType"]) == ("image", "image/png"), image["mimeType"]
    assert base64.b64decode(image["data"]) == photo
    assert "no file" in mcp.call("download_file", {"chat_id": bob, "message_id": 1}, error=True)
    voice = mcp.call("transcribe_voice", {"chat_id": bob, "message_id": 3})
    assert voice["transcript"] == "Call me at 137", voice

    # Files: up, one, an album, and a voice message
    files = app.root / "to send"
    files.mkdir()
    for name in ("one.png", "two.png"):
        (files / name).write_bytes(photo)
    (files / "notes.txt").write_text("137")
    (files / "voice.ogg").write_bytes(b"OggS")
    sent = mcp.call("send_files", {
        "chat_id": bob, "paths": [str(files / "notes.txt")], "caption": "Notes",
        "reply_to_message_id": 4,
    })["messages"]
    assert len(sent) == 1 and sent[0]["text"] == "notes.txt: Notes", sent
    assert sent[0]["reply_to_message_id"] == 4 and not sent[0].get("sending"), sent
    album = mcp.call("send_files", {
        "chat_id": bob, "paths": [str(files / "one.png"), str(files / "two.png")],
    })["messages"]
    assert len({m["album_id"] for m in album}) == 1 and len(album) == 2, album
    contents = app.requests("sendMessageAlbum")[-1]["request"]["input_message_contents"]
    assert [c["photo"]["photo"]["path"] for c in contents] == [
        str(files / "one.png"), str(files / "two.png")
    ], contents
    sent = mcp.call("send_files", {
        "chat_id": bob, "paths": [str(files / "voice.ogg")], "send_as": "voice",
    })["messages"]
    assert sent[0]["content_type"] == "voice_note", sent
    # Not a key, not even together with other files or behind a link
    (files / ".secret").write_text("137")
    (files / "link.txt").symlink_to(files / ".secret")
    before = len(app.requests("sendMessage")) + len(app.requests("sendMessageAlbum"))
    for name in (".secret", "link.txt"):
        error = mcp.call("send_files", {
            "chat_id": bob, "paths": [str(files / "notes.txt"), str(files / name)],
        }, error=True)
        assert "hidden or private" in error, error
    binlog = next((app.root / "data").rglob("td.binlog"))
    error = mcp.call("send_files", {"chat_id": bob, "paths": [str(binlog)]}, error=True)
    assert "hidden or private" in error, error
    after = len(app.requests("sendMessage")) + len(app.requests("sendMessageAlbum"))
    assert after == before, "a refused file was sent"

    # A message that Telegram refuses is an error.
    error = mcp.call("send_message", {"chat_id": bob, "text": "Refuse this"}, error=True)
    assert "CHAT_WRITE_FORBIDDEN" in error, error

    # Two messages with the same text have ids of their own.
    twice = [
        mcp.call("send_message", {"chat_id": bob, "text": "Twice"})["message"]["id"]
        for _ in range(2)
    ]
    assert twice[0] != twice[1], twice

    # Forwarding, polls, reactions
    forwarded = mcp.call("forward_messages", {
        "from_chat_id": bob, "message_ids": [4, 2], "chat_id": carol,
    })["messages"]
    assert len(forwarded) == 2 and all(m["forwarded"] for m in forwarded), forwarded
    assert app.requests("forwardMessages")[-1]["request"]["message_ids"] == [2, 4]
    error = mcp.call("forward_messages", {
        "from_chat_id": bob, "message_ids": [2, 9999], "chat_id": carol,
    }, error=True)
    assert "Nothing was forwarded" in error, error
    voted = mcp.call("vote_poll", {"chat_id": bob, "message_id": 5, "option_ids": [1]})
    options = voted["message"]["poll"]["options"]
    assert [o["is_chosen"] for o in options] == [False, True], options
    assert options[1]["voter_count"] == 2, options
    for option_ids, reason in (([0, 1], "one answer"), ([137], "no option 137")):
        error = mcp.call(
            "vote_poll", {"chat_id": bob, "message_id": 5, "option_ids": option_ids}, error=True
        )
        assert reason in error, error
    reaction = {"chat_id": bob, "message_id": 5, "emoji": "👍"}
    reactions = mcp.call("set_reaction", reaction)["reactions"]
    assert reactions == [{"emoji": "👍", "count": 1, "is_chosen": True}], reactions
    assert mcp.call("set_reaction", {**reaction, "remove": True})["reactions"] == []

    # Drafts and reading
    draft = {"chat_id": carol, "text": "To be checked"}
    assert mcp.call("save_draft", draft) == {"saved": True, "previous_draft": None}
    assert mcp.call("get_chat", {"chat_id": carol})["draft"] == "To be checked"
    cleared = mcp.call("save_draft", {"chat_id": carol, "text": ""})
    assert cleared == {"saved": False, "previous_draft": "To be checked"}, cleared
    assert "topic_id" in mcp.call("mark_as_read", {"chat_id": forum}, error=True)
    mcp.call("mark_as_read", {"chat_id": forum, "topic_id": 3})
    mcp.call("mark_as_read", {"chat_id": carol})
    app.wait_for("nothing unread", lambda: mcp.call("read_unread")["unread_chat_count"] == 0)

    mcp.close()
    # get_chat answers without the description when the request fails.
    unsupported = {r["request"]["@type"] for r in app.requests() if r.get("unsupported")}
    assert unsupported <= {"getUserFullInfo"}, unsupported
    app.quit()


def mcp_server_with_and_without_the_window(app, runtime):
    clients = start_with_mcp(app)
    assert app.state()["window"][0] == "true"

    socket = runtime / "paper-plane" / f"mcp-{APP_ID}.sock"
    app.wait_for("the socket", socket.exists)
    assert socket.stat().st_mode & 0o777 == 0o600, oct(socket.stat().st_mode)
    assert socket.parent.stat().st_mode & 0o777 == 0o700, oct(socket.parent.stat().st_mode)

    # An unknown token is refused, and the client is told why.
    stranger = McpClient(app, token="ppmcp_" + "1" * 64)
    response = stranger.request("initialize", {"protocolVersion": "2025-06-18"})
    assert "unknown token" in response["error"]["message"], response
    stranger.close()

    # Next to the open window.
    mcp = McpClient(app)
    info = mcp.initialize()
    assert info["serverInfo"]["name"] == "paper-plane", info
    tools = {t["name"] for t in mcp.request("tools/list")["result"]["tools"]}
    assert {"find_chats", "read_messages", "search_messages", "send_message",
            "edit_message", "delete_messages", "press_button"} <= tools, tools

    chats = mcp.call("list_chats")["chats"]
    assert [c["id"] for c in chats] == [1001, 1002], chats
    found = mcp.call("find_chats", {"query": "alice", "include_public": False})["chats"]
    assert [c["id"] for c in found] == [1001], found

    messages = mcp.call("read_messages", {"chat_id": 1001})["messages"]
    assert [m["id"] for m in messages] == [3, 2, 1], messages
    assert messages[0]["text"] == "Did the end-to-end test pass?", messages[0]
    older = mcp.call("read_messages", {"chat_id": 1001, "from_message_id": 3})["messages"]
    assert [m["id"] for m in older] == [2, 1], older
    # The messages of one person only.
    alices = mcp.call("search_messages", {"chat_id": 1001, "sender": 1001})["messages"]
    assert [m["id"] for m in alices] == [3, 1], alices
    assert all(m["sender"]["id"] == 1001 for m in alices), alices

    # A reply, which the open window shows.
    sent = mcp.call("send_message", {
        "chat_id": 1001, "text": "Hi from MCP", "reply_to_message_id": 3,
    })["message"]
    assert sent["reply_to_message_id"] == 3 and not sent.get("sending"), sent
    request = app.requests("sendMessage")[-1]["request"]
    assert request["reply_to"]["message_id"] == 3, request
    app.open_chat(1001)
    app.wait_for(
        "the message of MCP in the window",
        lambda: any(text == "Hi from MCP" for _, text in app.state()["messages"]),
    )

    edited = mcp.call("edit_message", {
        "chat_id": 1001, "message_id": sent["id"], "text": "Edited by MCP",
    })["message"]
    assert edited["text"] == "Edited by MCP", edited
    # A message of somebody else is not touched, nor the own one with it.
    error = mcp.call("edit_message", {"chat_id": 1001, "message_id": 3, "text": "x"}, error=True)
    assert "not a message of the user" in error, error
    error = mcp.call(
        "delete_messages", {"chat_id": 1001, "message_ids": [3, sent["id"]]}, error=True
    )
    assert "Nothing was deleted" in error, error
    assert not app.requests("deleteMessages"), "a refused deletion reached TDLib"
    deleted = mcp.call("delete_messages", {"chat_id": 1001, "message_ids": [sent["id"]]})
    assert deleted["deleted"] == [sent["id"]], deleted
    assert app.requests("deleteMessages")[-1]["request"]["revoke"] is True

    # Reading only: the client is told the tools changed, writing is refused.
    gsettings_set(app, "mcp-mode", "read")
    app.wait_for(
        "the changed tools",
        lambda: mcp.request("ping")
        and any(n.get("method") == "notifications/tools/list_changed" for n in mcp.notifications),
    )
    tools = {t["name"] for t in mcp.request("tools/list")["result"]["tools"]}
    assert "send_message" not in tools and "read_messages" in tools, tools
    error = mcp.call("send_message", {"chat_id": 1001, "text": "no"}, error=True)
    assert "only to read" in error, error

    # Removing the client disconnects it.
    gsettings_set(app, "mcp-clients", "@a(ssx) []")
    mcp.wait_for_end()
    gsettings_set(app, "mcp-clients", clients)
    gsettings_set(app, "mcp-mode", "read-write")
    app.quit()

    # Without Paper Plane: the bridge starts it without a window.
    quick_quit = {"PAPER_PLANE_MCP_IDLE_QUIT": "3"}
    app.env.update(quick_quit)
    mcp = McpClient(app)
    mcp.initialize()
    assert [c["id"] for c in mcp.call("list_chats")["chats"]] == [1001, 1002]
    pid = bus_pid()
    assert pid, "the application started by the bridge is not on the bus"
    app.process = Pid(pid)
    assert app.state()["window"][0] == "false", "the application started with a window"

    # Opening Paper Plane shows the window of that process; MCP goes on.
    result = subprocess.run(
        [app.args.app], env=app.env, capture_output=True, text=True, timeout=30
    )
    assert result.returncode == 0, result.stderr
    app.wait_for("the window", lambda: app.state()["window"][0] == "true")
    assert bus_pid() == pid
    assert mcp.call("read_messages", {"chat_id": 1002})["messages"][0]["text"] == "Bob says hello"
    # With its window opened, it stays after the client leaves.
    mcp.close()
    time.sleep(5)
    app.assert_alive()

    # Quitting Paper Plane while a client is connected: the bridge starts it
    # again without a window, and the session of the client goes on.
    mcp = McpClient(app)
    mcp.initialize()
    app.quit()
    assert [c["id"] for c in mcp.call("list_chats")["chats"]] == [1001, 1002]
    headless = bus_pid()
    assert headless and headless != pid, "the bridge did not start Paper Plane again"
    app.process = Pid(headless)
    assert app.state()["window"][0] == "false", "the application started with a window"
    result = subprocess.run(
        [app.args.app], env=app.env, capture_output=True, text=True, timeout=30
    )
    assert result.returncode == 0, result.stderr
    app.wait_for("the window", lambda: app.state()["window"][0] == "true")
    mcp.close()

    # Closing the window while a client is connected keeps it for the client,
    # even without run-in-background; it quits after the client leaves.
    mcp = McpClient(app)
    mcp.initialize()
    app.action("auto-set-boolean", "('run-in-background', false)")
    app.action("auto-close-window")
    app.wait_for("the hidden window", lambda: app.state()["window"][0] == "false")
    assert mcp.call("get_chat", {"chat_id": 1001})["id"] == 1001
    mcp.close()
    app.process.wait(timeout=20)

    # Started for a client, it quits after the client leaves.
    gsettings_set(app, "run-in-background", "true")
    mcp = McpClient(app)
    mcp.initialize()
    app.process = Pid(bus_pid())
    mcp.call("list_chats")
    mcp.close()
    app.process.wait(timeout=20)

    # Turned off, the bridge does not start it, and says why.
    gsettings_set(app, "mcp-mode", "off")
    mcp = McpClient(app)
    response = mcp.request("initialize", {"protocolVersion": "2025-06-18"})
    assert "turned off" in response["error"]["message"], response
    mcp.close()
    assert bus_pid() is None, "the bridge started the application although MCP is off"


def test_hotkeys_follow_the_config_file(app):
    """The hotkeys (`auto-hotkey` runs a key through the same controllers as
    the keyboard): the chat list, the composer and the focused message with
    their default keys, then a key of hotkeys.toml, which is read again as
    soon as it changes and replaces the default."""
    app.wait_until_logged_in()
    app.open_chat(1001)

    def open_chat():
        return app.state().get("open-chat", [None])[0]

    def bar():
        return app.state().get("action-bar", [None])[0]

    def press(keys):
        app.hotkey(keys)

    app.wait_for("Alice's chat", lambda: open_chat() == "1001")
    # The keys move from the selected chat: wait for it and the next one.
    app.wait_for(
        "both chats in the chat list, Alice's selected",
        lambda: {"1001", "1002"} <= {row[0] for row in app.chat_rows()}
        and app.state().get("selected-chat", [None])[0] == "1001",
    )

    # The chat list
    press("<Control>Tab")
    app.wait_for("the next chat", lambda: open_chat() == "1002")
    press("<Alt>Up")
    app.wait_for("the previous chat", lambda: open_chat() == "1001")
    press("<Control>2")
    app.wait_for("the second chat", lambda: open_chat() == "1002")
    press("<Control>1")
    app.wait_for("the first chat", lambda: open_chat() == "1001")

    # The composer: Up in the empty composer edits the last own message,
    # Escape ends it.
    app.action("auto-composer-text", "''")
    app.wait_for("the focused composer", lambda: "GtkTextView" in app.state()["focus"][0])
    # Up edits a shown message: wait for the history of the chat opened again.
    app.wait_for("the last own message", lambda: (r := history_ids(app, 1001)) and 2 in r[1])
    press("Up")
    app.wait_for("the edit of the last own message", lambda: bar() == "Editing(2)")
    press("Escape")
    app.wait_for("the end of the edit", lambda: bar() == "Composing")
    app.action("auto-composer-text", "'hello'")
    press("<Control>b")
    app.wait_for(
        "the marks of bold text", lambda: app.state().get("composer-text") == ["hello****"]
    )

    # The focused message: Shift+Tab goes from the composer to the newest
    # message, R replies to it, Escape goes back to the composer.
    press("<Shift>Tab")
    app.wait_for("a focused message", lambda: "GtkListView" in app.state()["focus"][0])
    press("r")
    app.wait_for("a reply to the focused message", lambda: bar() == "Replying(3)")
    press("Escape")
    app.wait_for("the composer again", lambda: "GtkTextView" in app.state()["focus"][0])
    press("Escape")
    app.wait_for("the end of the reply", lambda: bar() == "Composing")

    # hotkeys.toml replaces the key of the next chat as soon as it is saved.
    config = app.root / "config" / "paper-plane-devel"
    config.mkdir(parents=True, exist_ok=True)
    (config / "hotkeys.toml").write_text(
        'sidebar.next-chat = "<Alt>j"\n"app.ghost-mode" = "<Control><Alt>g"\n'
        '"chat-history.reply-prev" = "<Alt>r"\n"chat-history.reply-next" = "<Alt>t"\n'
    )

    def next_with_the_new_key():
        press("<Alt>j")
        return open_chat() == "1002"

    app.wait_for("the next chat with the key of hotkeys.toml", next_with_the_new_key)
    press("<Alt>Up")
    app.wait_for("the previous chat", lambda: open_chat() == "1001")
    press("<Control>Tab")
    time.sleep(0.5)
    assert open_chat() == "1001", "the default key still works"

    # Nor have the replies to older and newer messages.
    press("<Alt>r")
    app.wait_for("a reply to the newest message", lambda: bar() == "Replying(3)")
    press("<Alt>r")
    app.wait_for("a reply to an older message", lambda: bar() == "Replying(2)")
    press("<Alt>t")
    press("<Alt>t")
    app.wait_for("no reply past the newest message", lambda: bar() == "Composing")

    # Ghost mode has no key until the file gives it one.
    assert app.state()["ghost-mode"] == ["false"]
    press("<Control><Alt>g")
    app.wait_for("ghost mode on", lambda: app.state()["ghost-mode"] == ["true"])
    press("<Control><Alt>g")
    app.wait_for("ghost mode off", lambda: app.state()["ghost-mode"] == ["false"])

    # A wrong entry is reported, and the others still apply.
    (config / "hotkeys.toml").write_text('"no.such-hotkey" = "x"\n')
    app.wait_for(
        "the toast about the wrong entry",
        lambda: "no.such-hotkey" in "\t".join(app.state().get("toast", [])),
    )
    press("<Control>Tab")
    app.wait_for("the default key back", lambda: open_chat() == "1002")

    app.assert_all_requests_supported()
    app.quit()


def test_search_in_the_open_chat(app):
    """Ctrl+F searches in the open chat: the results take the place of the
    history, a result is shown in the history with its place among them, the
    keys step through them, and Escape goes back to the results and then to
    where the history was. In a forum only the open topic is searched."""
    app.wait_until_logged_in()
    app.open_chat(1004)
    app.wait_for("Dave's messages", lambda: (r := history_ids(app, 1004)) and 137 in r[1])

    def search():
        """(mode, query, count, selected message)"""
        return tuple(app.state()["chat-search"])

    def results():
        return [r[0] for r in app.state().get("chat-search-results", [])]

    def key(name):
        app.action("auto-chat-search-key", f"'{name}'")

    app.action("auto-composer-text", "''")
    app.hotkey("<Control>f")
    app.wait_for("the search", lambda: search() == ("Results", "", "", "0"))
    app.wait_for("the focus in the query", lambda: "GtkSearchEntry" in app.state()["focus"][0])
    app.action("auto-chat-search", "'BUILD'")
    app.wait_for("the results", lambda: results() == [110, 60, 10])
    if search() != ("Results", "BUILD", "3 messages", "110"):
        raise Failure(f"unexpected results: {search()}")
    time.sleep(0.5)  # The header fades in.
    app.screenshot("chat-search-results")

    # The second result, in the history; then the older one and back.
    key("Down")
    app.wait_for("the second result", lambda: search()[3] == "60")
    key("Return")
    app.wait_for("the second result in the chat", lambda: search()[0] == "Message")
    if search() != ("Message", "BUILD", "2 of 3", "60"):
        raise Failure(f"unexpected result: {search()}")
    app.wait_for("the history at it", lambda: app.state()["history"][1] == "60")
    time.sleep(0.5)  # The history settles at the message.
    app.screenshot("chat-search-message")
    app.action("auto-window-size", "(360, 720)")
    app.wait_for("the phone layout", lambda: app.state()["window"][2].startswith("360x"))
    time.sleep(0.5)
    app.screenshot("chat-search-message-phone")
    app.action("auto-window-size", "(1280, 800)")
    app.wait_for("the wide layout", lambda: app.state().get("split", [""])[0] == "false")
    key("Up")
    app.wait_for("the oldest result", lambda: search()[2:] == ("3 of 3", "10"))
    app.wait_for("the history at the oldest", lambda: app.state()["history"][1] == "10")
    key("Up")  # There is no older one.
    key("Down")
    app.wait_for("the newer result", lambda: search()[2:] == ("2 of 3", "60"))

    # Escape: the results again, then the newest messages, as before.
    key("Escape")
    app.wait_for("the results again", lambda: search()[0] == "Results" and len(results()) == 3)
    key("Escape")
    app.wait_for("the end of the search", lambda: search() == ("Off", "", "", "0"))
    app.wait_for(
        "the newest messages again",
        lambda: app.state()["history"][0] == "true" and 137 in history_ids(app, 1004)[1],
    )

    # Nothing is found; another chat ends the search.
    app.hotkey("<Control>f")
    app.wait_for("another search", lambda: search()[0] == "Results")
    app.action("auto-chat-search", "'nothing like it'")
    app.wait_for("an empty search", lambda: search()[1:3] == ("nothing like it", ""))
    time.sleep(0.5)
    app.screenshot("chat-search-empty")
    app.open_chat(-1001370)
    app.wait_for("no search in another chat", lambda: search()[0] == "Off")

    # A forum: its topics are searched, not the list of them.
    app.wait_for("the topics", lambda: app.state().get("topic"))
    app.hotkey("<Control>f")
    app.wait_for("no search in the list of topics", lambda: search()[0] == "Off")
    app.action("auto-open-topic", "3")
    app.wait_for("the topic", lambda: app.state().get("open-topic", [None])[0] == "3")
    app.action("auto-composer-text", "''")
    app.hotkey("<Control>f")
    app.wait_for("the search in the topic", lambda: search()[0] == "Results")
    app.action("auto-chat-search", "'build'")
    app.wait_for("the results of the topic", lambda: results() == [4, 2])
    time.sleep(0.5)
    app.screenshot("chat-search-topic")
    key("Return")
    app.wait_for("the result in the topic", lambda: search()[:3] == ("Message", "build", "1 of 2"))
    app.action("auto-open-topic", "4")
    app.wait_for("no search in another topic", lambda: search()[0] == "Off")

    topics = [
        (r["request"]["topic_id"] or {}).get("forum_topic_id")
        for r in app.requests("searchChatMessages")
        if r["request"]["query"] == "build"
    ]
    if topics != [3]:
        raise Failure(f"the search asked for the topics {topics}")
    app.assert_all_requests_supported()


def test_keys_of_the_composer_move_in_the_history(app):
    """With the focus in the composer, Page Up and Page Down scroll the
    history; Up and Down go through the own messages that can be edited, as
    long as nothing typed would be lost, and keep the draft; Ctrl+Up and
    Ctrl+Down move the focus by one message."""
    app.wait_until_logged_in()
    app.open_chat(1004)

    def press(keys):
        app.hotkey(keys)

    def value(key):
        return app.state().get(key, [None])[0]

    def scroll():
        return float(app.state()["scroll"][0])

    def in_composer():
        return "GtkTextView" in value("focus")

    history_filled(app, 1004, 105)
    app.action("auto-composer-text", "''")
    app.wait_for("the focused composer", in_composer)

    # Page Up and Page Down
    bottom = scroll()
    page = float(app.state()["scroll"][1])
    press("Page_Up")
    app.wait_for("the history a page up", lambda: not at_bottom(app.state()))
    assert in_composer(), "Page Up took the focus from the composer"
    assert page / 2 < bottom - scroll() <= page or scroll() > bottom, app.state()["scroll"]
    press("Page_Down")
    app.wait_for("the bottom again", lambda: at_bottom(app.state()))

    # Up skips the message that cannot be edited.
    press("Up")
    app.wait_for("the edit of the last own message", lambda: value("action-bar") == "Editing(104)")
    assert app.state()["composer-text"] == ["The last own message"]
    press("Up")
    app.wait_for("the edit of the one before", lambda: value("action-bar") == "Editing(101)")
    assert app.state()["composer-text"] == ["The first own message"]
    press("Up")
    app.wait_for("the edit of an older one", lambda: value("action-bar") == "Editing(99)")
    # Down goes back, and after the last one ends the edit.
    press("Down")
    app.wait_for("the newer one again", lambda: value("action-bar") == "Editing(101)")
    press("Down")
    app.wait_for("the last own message again", lambda: value("action-bar") == "Editing(104)")
    press("Down")
    app.wait_for("the end of the edit", lambda: value("action-bar") == "Composing")

    # A changed text is not thrown away.
    press("Up")
    app.wait_for("another edit", lambda: value("action-bar") == "Editing(104)")
    app.action("auto-composer-text", "' changed'")
    app.wait_for(
        "the changed text",
        lambda: app.state()["composer-text"] == ["The last own message changed"],
    )
    press("Up")
    time.sleep(0.5)
    assert value("action-bar") == "Editing(104)"
    assert app.state()["composer-text"] == ["The last own message changed"]
    press("Escape")
    app.wait_for("the end of the changed edit", lambda: value("action-bar") == "Composing")

    # Ctrl+Up and Ctrl+Down: from the composer to the newest message, by one
    # message, and back.
    for expected in ("105", "104", "103"):
        press("<Control>Up")
        app.wait_for(f"the focus on {expected}", lambda: value("focused-message") == expected)
    app.screenshot("focused-message")
    for expected in ("104", "105"):
        press("<Control>Down")
        app.wait_for(f"the focus on {expected}", lambda: value("focused-message") == expected)
    press("<Control>Down")
    app.wait_for("the composer after the newest message", in_composer)

    # Far up, beyond the view: the history follows the focus.
    for expected in range(105, 75, -1):
        press("<Control>Up")
        app.wait_for(
            f"the focus on {expected}", lambda: value("focused-message") == str(expected)
        )
    assert not at_bottom(app.state()), "the history did not follow the focus"
    press("Escape")
    app.wait_for("the composer again", in_composer)

    # An edit started over a draft, and moved to another message, keeps it.
    app.action("auto-composer-text", "'a draft'")
    app.wait_for("the draft", lambda: app.state()["composer-text"] == ["a draft"])
    press("<Shift>Tab")
    app.wait_for("the newest message", lambda: value("focused-message") == "105")
    press("<Control>Up")
    app.wait_for("the last own message", lambda: value("focused-message") == "104")
    press("e")
    app.wait_for("its edit", lambda: value("action-bar") == "Editing(104)" and in_composer())
    press("Up")
    app.wait_for("the edit before", lambda: value("action-bar") == "Editing(101)")
    press("Escape")
    app.wait_for("the end of the edit", lambda: value("action-bar") == "Composing")
    # The fake does not tell the saved draft back, so look at what was saved.
    saved = app.requests("setChatDraftMessage")[-1]["request"]["draft_message"]
    assert saved and saved["content"]["text"]["text"] == "a draft", saved

    app.assert_all_requests_supported()
    app.quit()


def test_preferences_pages(app):
    """The preferences are split into pages, whose tabs are at the top of the
    dialog, and at its bottom on a phone, where their names fit; the MCP
    server has a page of its own, opened from its row."""
    app.wait_until_logged_in()

    def show(page, tabs):
        app.action("auto-preferences", f"'{page}'")
        app.wait_for(
            f"the page {page}, with the tabs at the {tabs}",
            lambda: app.state().get("preferences") == [page, tabs, ""])
        time.sleep(0.5)  # The transition between the pages.

    for size, tabs, name in (((1000, 760), "top", "desktop"), ((360, 720), "bottom", "phone")):
        app.action("auto-window-size", str(size))
        for page in ("general", "media", "messages", "mcp"):
            show(page, tabs)
            app.screenshot(f"preferences-{page}-{name}")
        show("general", tabs)

    app.quit()


TESTS = [
    ("search-in-the-open-chat", "chat-search.json", test_search_in_the_open_chat),
    ("pinned-messages", "pinned.json", test_pinned_messages),
    ("chat-list-open-and-send", "two-chats.json", test_chat_list_open_and_send),
    ("composer-grows-with-the-text", "two-chats.json", test_composer_grows_with_the_text),
    ("composer-menu-on-long-press", "two-chats.json", test_composer_menu_on_long_press),
    ("login-with-phone-number", "login.json", test_login_with_phone_number),
    ("telegram-api-credentials-of-the-user", "login.json", test_telegram_api_credentials_of_the_user),
    ("survives-failing-view-messages", "view-messages-fails.json", test_survives_failing_view_messages),
    ("survives-failing-open-and-close-chat", "open-chat-fails.json", test_survives_failing_open_and_close_chat),
    ("survives-failing-get-me", "get-me-fails.json", test_survives_failing_get_me),
    ("survives-unsupported-auth-state", "email-login.json", test_survives_unsupported_auth_state),
    ("media-replies-reactions-and-permissions", "rich-chat.json", test_media_replies_reactions_and_permissions),
    ("album-photos-open-as-clicked", "photo-album.json", test_album_photos_open_as_clicked),
    ("opened-photos-are-downloaded-without-auto-download", "photo-album.json", test_opened_photos_are_downloaded_without_auto_download),
    ("photos-download-on-click-without-auto-download", "rich-chat.json", test_photos_download_on_click_without_auto_download),
    ("gifs-play-and-pause-on-click", "animation.json", test_gifs_play_and_pause_on_click),
    ("gifs-are-previewed-by-their-thumbnail", "animation.json",
     test_gifs_are_previewed_by_their_thumbnail),
    ("gifs-without-a-thumbnail-show-their-first-frame", "animation-without-thumbnail.json",
     test_gifs_without_a_thumbnail_show_their_first_frame),
    ("gifs-autoplay", "animation.json", test_gifs_autoplay),
    ("preferences-pages", "two-chats.json", test_preferences_pages),
    ("links-and-tables", "links-and-tables.json", test_links_and_tables),
    ("polls-vote-retract-and-stop", "polls.json", test_polls_vote_retract_and_stop),
    ("animated-emoji-have-skin-tones", "animated-emoji.json", test_animated_emoji_have_skin_tones),
    ("runs-in-the-background", "two-chats.json", test_runs_in_the_background),
    ("messages-in-the-background-stay-unread", "scroll-button.json", test_messages_in_the_background_stay_unread),
    ("sending-reveals-the-message", "long-chat.json", test_sending_reveals_the_message),
    ("sending-a-photo-reveals-it", "long-read-chat-upload.json", test_sending_a_photo_reveals_it),
    ("long-chat-opens-at-the-bottom", "long-read-chat.json", test_long_chat_opens_at_the_bottom),
    ("scrolling-loads-older-messages", "long-read-chat.json", test_scrolling_loads_older_messages),
    ("history-is-filled-whatever-the-way-back", "history-comes-back.json", test_history_is_filled_whatever_the_way_back),
    ("scroll-down-button-is-shown-above-the-bottom", "long-read-chat.json", test_scroll_down_button_is_shown_above_the_bottom),
    ("shorter-window-keeps-the-bottom", "long-read-chat.json", test_shorter_window_keeps_the_bottom),
    ("scroll-down-button-follows-new-messages", "scroll-button.json", test_scroll_down_button_follows_new_messages),
    ("new-messages-are-followed-after-the-view-shrinks", "scroll-button.json", test_new_messages_are_followed_after_the_view_shrinks),
    ("scroll-down-button-after-switching-chats", "scroll-button.json", test_scroll_down_button_after_switching_chats),
    ("scroll-down-button-is-hidden-in-a-short-chat", "two-chats.json", test_scroll_down_button_is_hidden_in_a_short_chat),
    ("jump-to-message-and-back-to-the-newest", "long-read-chat.json", test_jump_to_message_and_back_to_the_newest),
    ("scroll-down-reaches-the-newest-and-reads-the-chat", "long-chat.json", test_scroll_down_reaches_the_newest_and_reads_the_chat),
    ("ghost-mode-keeps-viewed-messages-unread", "long-chat.json", test_ghost_mode_keeps_viewed_messages_unread),
    ("ghost-mode-of-a-contact-spares-the-other-chats", "ghost-contact.json", test_ghost_mode_of_a_contact_spares_the_other_chats),
    ("mention-button-goes-to-the-unread-mentions", "mentions.json", test_mention_button_goes_to_the_unread_mentions),
    ("search-finds-chats-contacts-and-public-chats", "search.json", test_search_finds_chats_contacts_and_public_chats),
    ("search-finds-chats-in-the-other-layout", "search.json", test_search_finds_chats_in_the_other_layout),
    ("search-opens-the-found-chat", "search-open.json", test_search_opens_the_found_chat),
    ("contacts-open-the-chosen-chat", "search-open.json", test_contacts_open_the_chosen_chat),
    ("new-group-and-channel", "new-chats.json", test_new_group_and_channel),
    ("register-a-new-account", "registration.json", test_register_a_new_account),
    ("replies-photos-and-files-are-sent", "two-chats.json", test_replies_photos_and_files_are_sent),
    ("quits-although-tdlib-hangs-at-exit", "hang-at-exit.json", test_quits_although_tdlib_hangs_at_exit),
    ("selection-copy-and-reply", "selection.json", test_selection_copy_and_reply),
    ("reply-with-quote", "selection.json", test_reply_with_quote),
    ("selection-delete", "selection.json", test_selection_delete),
    ("selection-forward", "selection.json", test_selection_forward),
    ("save-to-saved-messages", "selection.json", test_save_to_saved_messages),
    ("gifts-in-the-chat-and-the-profile", "gifts.json", test_gifts_in_the_chat_and_the_profile),
    ("profile-shared-media-jumps-to-the-message", "shared-media.json", test_profile_shared_media_jumps_to_the_message),
    ("forum-is-split-into-topics", "forum.json", test_forum_is_split_into_topics),
    ("avatar-opens-the-profile-of-the-sender", "forum.json", test_avatar_opens_the_profile_of_the_sender),
    ("profile-message-block-and-report-spam", "forum.json", test_profile_message_block_and_report_spam),
    ("reading-a-topic-resets-its-unread-count", "forum.json", test_reading_a_topic_resets_its_unread_count),
    ("group-members-and-management", "forum-owner.json", test_group_members_and_management),
    ("group-members-without-admin-rights", "forum.json", test_group_members_without_admin_rights),
    ("group-made-public-and-private", "new-chats.json", test_group_made_public_and_private),
    ("topic-mentions-are-found-when-the-server-lags", "forum-stale-mentions.json", test_topic_mentions_are_found_when_the_server_lags),
    ("arrows-move-between-folders-and-chats", "folders.json",
     test_arrows_move_between_folders_and_chats),
    ("folder-counter-is-explained-by-its-rows", "folders.json", test_folder_counter_is_explained_by_its_rows),
    ("forum-badge-is-the-sum-of-its-topics", "forum-unread-topic.json", test_forum_badge_is_the_sum_of_its_topics),
    ("forum-badge-survives-a-failed-topic-load", "forum-flood.json", test_forum_badge_survives_a_failed_topic_load),
    ("forum-topics-load-without-a-request-per-topic", "forum.json", test_forum_topics_load_without_a_request_per_topic),
    ("deleted-and-edited-messages-are-kept", "archive.json", test_deleted_and_edited_messages_are_kept),
    ("auto-delete-notice-above-the-composer", "auto-delete.json", test_auto_delete_notice_above_the_composer),
    ("keep-history-keeps-auto-deleted-messages", "auto-delete.json", test_keep_history_keeps_auto_deleted_messages),
    ("mcp-server-with-and-without-the-window", "two-chats.json", test_mcp_server_with_and_without_the_window),
    ("mcp-tools", "mcp-tools.json", test_mcp_tools),
    ("voice-notes-are-transcribed", "voice-transcripts.json", test_voice_notes_are_transcribed),
    ("speech-is-recognized-on-this-computer", "speech.json", test_speech_is_recognized_on_this_computer),
    ("hotkeys-follow-the-config-file", "two-chats.json", test_hotkeys_follow_the_config_file),
    ("composer-keys-move-in-the-history", "composer-keys.json",
     test_keys_of_the_composer_move_in_the_history),
]


def linked_tdlib_version(app):
    """The version in the libtdjson.so.<version> the binary needs, if found."""
    try:
        dynamic = subprocess.run(["readelf", "-d", app], capture_output=True, text=True).stdout
    except OSError:
        return None
    match = re.search(r"\[libtdjson\.so\.([0-9.]+)\]", dynamic)
    return match.group(1) if match else None


# The longest test takes about a minute on CI; E2E_TEST_TIMEOUT changes it.
TEST_TIMEOUT = int(os.environ.get("E2E_TEST_TIMEOUT", "600"))


class TestTimeout(BaseException):
    """A test ran out of time. Not a Failure, nor an Exception, so that
    wait_for and the tests, which catch those and try again, let it through."""


def on_test_timeout(signum, frame):
    raise TestTimeout(f"the test took longer than {TEST_TIMEOUT} s, in {frame.f_code.co_name} "
                  f"({pathlib.Path(frame.f_code.co_filename).name}:{frame.f_lineno})")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--app", required=True, help="the Devel paper-plane binary")
    parser.add_argument("--fake-lib", required=True, help="the fake libtdjson.so")
    parser.add_argument("--tdlib-version", help="the TDLib the app links (default: from the binary, else 1.8.65)")
    parser.add_argument("--artifacts", help="keep profiles, logs and screenshots here")
    parser.add_argument("-k", help="only run tests whose name contains this")
    args = parser.parse_args()
    if not args.tdlib_version:
        args.tdlib_version = linked_tdlib_version(args.app) or "1.8.65"

    failed = []
    for name, scenario, test in TESTS:
        if args.k and args.k not in name:
            continue
        print(f"=== {name}", flush=True)
        app = App(args, SCENARIOS / scenario, name)
        error = None
        # A test that hangs (a read or a wait without a timeout) fails after
        # TEST_TIMEOUT instead of holding the CI job until it is cancelled,
        # which uploads no logs.
        signal.signal(signal.SIGALRM, on_test_timeout)
        signal.alarm(TEST_TIMEOUT)
        try:
            test(app)
        except (Failure, AssertionError, TestTimeout) as e:
            error = e or "assertion failed"
        except Exception as e:  # noqa: BLE001 - a broken expectation fails the test
            error = f"{type(e).__name__}: {e}"
        finally:
            signal.alarm(0)
        diagnostics = app.diagnostics() if error else ""
        log = app.close(args.artifacts)
        panics = [l for l in log.splitlines() if "panicked" in l]
        if panics and not error:
            error = f"the application panicked: {panics[0]}"
        problems = [
            l for l in log.splitlines() if GLIB_PROBLEMS.search(l) and not GTK_NOISE.search(l)
        ]
        if problems and not error:
            error = f"the application logged a GLib problem: {problems[0]}"
        if error:
            failed.append(name)
            print(f"FAIL {name}: {error}")
            if diagnostics:
                print(diagnostics)
            print("--- application log (tail)")
            print("\n".join(log.splitlines()[-40:]))
        else:
            print(f"ok   {name}")

    total = sum(1 for n, _, _ in TESTS if not args.k or args.k in n)
    print(f"\n{total - len(failed)} passed, {len(failed)} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
