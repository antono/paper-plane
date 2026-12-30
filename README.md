<h1 align="center">
  <img src="data/icons/app.drey.PaperPlane.svg" alt="Paper Plane" width="192" height="192"/>
  <br>
  Paper Plane
</h1>

<p align="center"><strong>Chat over Telegram on a modern and elegant client</strong></p>

<p align="center">
  <a href="https://hosted.weblate.org/engage/paper-plane/">
    <img src="https://hosted.weblate.org/widgets/paper-plane/-/main/svg-badge.svg" alt="Translation status" />
  </a>
  <a href="https://github.com/vitlav/paper-plane/actions/workflows/ci.yml">
    <img src="https://github.com/vitlav/paper-plane/actions/workflows/ci.yml/badge.svg" alt="CI status"/>
  </a>
  <a href="https://repology.org/project/paper-plane/versions">
    <img src="https://repology.org/badge/tiny-repos/paper-plane.svg" alt="Packaging status">
  </a>
  <a href="https://t.me/paperplanechat">
    <img src="https://img.shields.io/static/v1?label=Chat&message=@paperplanechat&color=blue&logo=telegram" alt="Telegram group">
  </a>
</p>

<br>

<p align="center">
  <img width=600 src="data/resources/screenshots/screenshot1.png" alt="Screenshot"/>
</p>

Paper Plane is an alternative Telegram client.
It uses libadwaita for its user interface and strives to meet the design principles of the GNOME desktop.

This repository, [vitlav/paper-plane](https://github.com/vitlav/paper-plane), is the maintained line of Paper Plane: it continues the original [paper-plane-developers/paper-plane](https://github.com/paper-plane-developers/paper-plane) and gathers the work of its forks, in particular of [aleks-demin](https://github.com/aleks-demin/paper-plane) and [antono](https://github.com/antono/paper-plane), to whom many thanks. Releases are made more often than upstream does. The development goes on in the main branch `main`.

Paper Plane is still under development and not yet feature-complete.
However, the following things are already working:

- The use of multiple accounts at the same time.
- Viewing text messages, images, stickers and files.
- Sending text messages and images.
- Replying to messages.
- Playing voice messages and reading their transcripts, made on your computer or, for Premium accounts, by Telegram.
- Dictating messages: the speech is recognized on your computer.
- Searching for groups and persons.

## Installation Instructions

<a href="https://repology.org/project/paper-plane/versions">
    <img src="https://repology.org/badge/vertical-allrepos/paper-plane.svg" alt="Packaging status" align="right">
</a>

Paper Plane is an in-development project and it isn't considered stable software yet.

Also, the included API credentials in the Flathub release are still very new and untested. In some cases, your account may end up banned by Telegram (check the `Telegram API Credentials` section below).

You can avoid that by using a custom built version of Paper Plane with provided API credentials via meson options, like [this AUR package](https://aur.archlinux.org/packages/paper-plane-git) which you may prefer using if you use Arch Linux. These API credentials
are much older and thus the risk of getting banned is reduced.

### Flathub Beta

But, if you still feel brave enough, you can install the latest release from `Flathub Beta`. To do this, you need to add the the Flathub Beta remote first
```shell
flatpak remote-add --if-not-exists flathub-beta https://flathub.org/beta-repo/flathub-beta.flatpakrepo
```
Then you can install the application by issuing
```shell
flatpak install flathub-beta app.drey.PaperPlane
```
Paper Plane can be kept up to date by issuing flatpak's update command like
```shell
flatpak update
```

### CI Build (Not Recommended)

You can also grab the latest CI build with test API credentials from [here](https://nightly.link/vitlav/paper-plane/workflows/ci/next).
Then you need to unzip the archive's content and install the application with the command `flatpak install paper-plane.flatpak`. Keep in mind that these test credentials are even more riskier than those from the Flathub release. Also, you need to manually keep it updated.

### NixOS (and Mobile NixOS)

The repository is a Nix flake that builds Paper Plane for `x86_64-linux` and `aarch64-linux` (phones and tablets running Mobile NixOS or NixOS on ARM) against the TDLib and tlottie of nixpkgs. Try it without installing:
```shell
nix run github:antono/paper-plane
```
To install it on NixOS, add the flake to the inputs of the system flake and the package to the system packages:
```nix
{
  inputs.paper-plane.url = "github:antono/paper-plane";

  outputs = { nixpkgs, paper-plane, ... }: {
    nixosConfigurations.phone = nixpkgs.lib.nixosSystem {
      system = "aarch64-linux";
      modules = [
        ({ pkgs, ... }: {
          environment.systemPackages = [
            paper-plane.packages.${pkgs.stdenv.hostPlatform.system}.default
          ];
        })
      ];
    };
  };
}
```
The package uses Telegram's test API credentials; set your own at run time (see [below](#telegram-api-credentials-at-run-time)), or in the build with `paper-plane.packages.<system>.default.overrideAttrs (old: { mesonFlags = (old.mesonFlags or [ ]) ++ [ "-Dtg_api_id=…" "-Dtg_api_hash=…" ]; })`.

Building on the phone itself, or on an x86_64 machine that emulates aarch64 (`boot.binfmt.emulatedSystems = [ "aarch64-linux" ];`), takes long with the release profile (link-time optimization on a single core). `paper-plane-quick` is the same application built without link-time optimization and without running the tests, for trying changes on a device:
```shell
nix build .#packages.aarch64-linux.paper-plane-quick
```
`nix develop` opens a shell with everything the Meson build needs.

### Android (Experimental)

Paper Plane runs on Android through the experimental Android backend of GTK (4.17.4 and later). Support is at an early prototype stage and is not yet in `main`: there are no released APKs, and the media player, Mini Apps, maps and translations are turned off in the Android build, because their libraries have no Android port yet. Expect crashes and missing features.

## Keyboard Shortcuts

The main actions have keys: the chat list (next and previous chat, the next unread one, the chats 1 to 9 with Ctrl+1…9, folders, the archive, pinning; the arrows move along the folders and the chats and between them, Enter opens the focused chat), the open chat (going through the messages one by one with Ctrl+Up/Down, scrolling them from the composer with Page Up/Down, editing the previous messages with Up in the empty composer, attaching a file, formatting), and the messages themselves: Shift+Tab goes from the composer to the messages, the arrows move between them, and R, E, F, Delete, Ctrl+C reply to, edit, forward, delete or copy the focused one. Ctrl+? shows all the keys as they are in force.

To change them, write `~/.config/paper-plane/hotkeys.toml` (`paper-plane-devel` for the development build; in the Flatpak, `~/.var/app/app.drey.PaperPlane/config/paper-plane/hotkeys.toml`). Each entry replaces the keys of one action, in the syntax of GTK accelerators; an empty list leaves the action without a key, and the actions that are not listed keep their defaults:
```toml
"chat-action-bar.select-file" = ["<Control>o", "<Control><Shift>a"]
"sidebar.next-chat" = ["<Alt>j", "<Control>Tab"]
"session.show-contacts" = []
"message-row.reply" = "<Shift>r"
"app.ghost-mode" = "<Control><Alt>g"   # no key by default
"chat-history.ghost-contact" = "<Alt>g"   # ghost mode for the contact, no key by default
```
The file is read again as soon as it is saved; a wrong entry is shown in a notification and keeps its default keys. The names of the actions are in [src/hotkeys.rs](src/hotkeys.rs).

## MCP Server (AI Assistants)

Paper Plane can let programs on the same computer, such as AI assistants, use the Telegram account through the [Model Context Protocol](https://modelcontextprotocol.io). It is off by default: turn it on in Preferences → MCP Server, either to **Read** or to **Read and Write**. The tools are:

| Tools | What they do |
| --- | --- |
| `list_chats`, `find_chats`, `get_chat` | Chats, groups, supergroups, channels and bots |
| `list_folders` | Chat folders; `list_chats` and `read_unread` take a folder |
| `list_topics` | Topics of a forum, with their unread counts |
| `read_messages`, `get_message` | Messages of a chat or a topic, also by date, or one by its link |
| `read_unread` | Everything unread, of all chats or of a folder, in one call |
| `search_messages`, `search_all_messages` | Search by text, sender, kind and date, in one chat or in all |
| `download_file` | Downloads the file of a message and returns its path, an image also to look at |
| `transcribe_voice` | The text of a voice message, recognized by Telegram |
| **Read and Write only** | |
| `send_message`, `edit_message`, `delete_messages` | Text messages; only your own are edited and deleted |
| `send_files` | Photos, videos, music, documents, albums and voice messages |
| `forward_messages`, `set_reaction`, `vote_poll`, `press_button` | Forwarding, reactions, polls and the buttons of bots |
| `mark_as_read`, `save_draft` | Reading a chat, and a draft for you to check and send |

Then add a client with the + button of MCP Clients: Paper Plane shows its configuration once, with a token of its own, for example:
```json
{
  "mcpServers": {
    "paper-plane": {
      "command": "paper-plane",
      "args": ["--mcp"],
      "env": { "PAPER_PLANE_MCP_TOKEN": "ppmcp_…" }
    }
  }
}
```
`paper-plane --mcp` connects the client to the running Paper Plane, with its window open or in the background, or starts Paper Plane without a window; started that way, it quits a minute after the last client leaves unless its window was opened.

Security: the server listens only on a Unix socket in `$XDG_RUNTIME_DIR` (mode 0600, in a directory of mode 0700), never on a network port. It accepts connections of the same user only, and only with the token of a client added in the preferences; the tokens are stored as SHA-256 hashes, and removing a client disconnects it. Secret chats are never available, and the content of messages that a chat protects from copying is withheld, as are its files. Files in hidden directories or with hidden names, where keys and passwords usually are, and the database of Paper Plane are never sent. In the Flatpak, only files that the sandbox has access to can be sent. With writing allowed, a client acts without asking, and messages of other people may try to trick an assistant into acting: allow writing only to clients you trust.

## Telegram API Credentials

Telegram requires custom clients to set some credentials for using their API. Paper Plane doesn't provide official API credentials, so the packagers are expected to set their own credentials for distributing the app, obtainable at https://my.telegram.org/. However, Paper Plane includes the Telegram's test credentials by default, which are very limited, but usable (especially for development). However, it's known that Telegram sometimes decides to ban accounts that use such credentials (especially newer accounts). For that reason, it's suggested to use your own API credentials, which can be set by using meson options (see the `Build Instructions` section below).

## Build Instructions

### Gnome Builder

Using Gnome Builder is the easiest way to get the app built without even using the terminal: just clone the repository and press the big "Run" button at the top and it will automatically build all the required dependencies together with the app.

### Meson

#### Prerequisites

The following packages are required to build Paper Plane. The minimum versions are those of ALT p11 (the oldest stack that is tested, by the job `minimum` of CI); newer libraries work, and the API newer than the minimum is used under a version check:

- meson
- cargo
- blueprint-compiler
- GTK >= 4.20
- libadwaita >= 1.8
- GLib >= 2.84
- libshumate >= 1.0.0
- libvpx (development headers)
- GStreamer >= 1.24 with gstreamer-video, gstreamer-allocators and gstreamer-gl (development headers), and EGL
- libtlottie >= 1.0.6 (pkg-config `tlottie`, the renderer of animated stickers of Telegram Desktop), unless tlottie is built into the binary with `-Dsticker-renderer=bundled`
- TDLib 1.8.65 or newer, up to 1.8.71 (the TL schema of every supported TDLib version is kept in `crates/tdlib-rs/tl/api_<version>.tl`)
- [Telegram API Credentials](https://my.telegram.org/) (optional, but recommended)

Additionally, Paper Plane requires the following GStreamer plugins installed in your system to correctly show all media files:

- gstreamer-libav
- gstreamer-plugins-good

#### Instructions

```shell
meson setup _build -Dtg_api_id=ID -Dtg_api_hash=HASH
ninja -C _build
sudo ninja -C _build install
```

#### Build modes

Paper Plane can be built in two ways, chosen with the Meson options `tdlib-backend` (the Cargo features `pkg-config`, `local-tdlib` and `download-tdlib`) and `sticker-renderer` (the Cargo features `tlottie` and `tlottie-bundled`):

- **With the system libraries** (`-Dtdlib-backend=pkg-config -Dsticker-renderer=system`, the defaults of Meson), for distributions: TDLib, libtlottie, GStreamer, libshumate and the GNOME libraries are found with pkg-config, the TDLib API is generated from the TL schema of the system TDLib version (`crates/tdlib-rs/tl/api_<version>.tl`), and nothing is downloaded at build time, so the build works offline (for example with `cargo vendor`d crates).
- **Self-contained**, for a single binary with few external dependencies: TDLib built from source and installed into a prefix (`-Dtdlib-backend=local-tdlib -Dlocal-tdlib-path=PREFIX`, the TDLib API is generated from the schema of its version, offline), or a prebuilt TDLib downloaded from GitHub at build time (`-Dtdlib-backend=download-tdlib`, requires network; the default features of a plain `cargo build`), and tlottie built into the binary from its git repository (`-Dsticker-renderer=bundled`). With `-Dtdlib-static=true` TDLib is linked statically; OpenSSL and zlib are linked statically too when the `lib` directory of the prefix has `libssl.a`, `libcrypto.a` and `libz.a`, and are the shared libraries of the system otherwise (`TDLIB_RS_STATIC_DEPS=auto|static|system` of tdlib-rs chooses).

```shell
meson setup _build -Dtg_api_id=ID -Dtg_api_hash=HASH -Dtdlib-backend=local-tdlib -Dlocal-tdlib-path=$HOME/td -Dsticker-renderer=bundled
ninja -C _build
sudo ninja -C _build install
```

The Flatpak build (`build-aux/app.drey.PaperPlane.Devel.json` for the Devel build, `build-aux/app.drey.PaperPlane.json` for the releases) bundles its own TDLib, built from source as a module of the manifest, and links it with `-Dtdlib-backend=local-tdlib -Dlocal-tdlib-path=/app`; tlottie is built into the binary (`-Dsticker-renderer=bundled`).

#### Telegram API credentials at run time

Without a rebuild, your own [credentials](https://my.telegram.org/) can be set in `~/.config/paper-plane/telegram-api.conf` (`paper-plane-devel` for the Devel build). When the file is there, it replaces the credentials of the build:

```ini
[Telegram API]
api_id=ID
api_hash=HASH
```

`api_id_file` and `api_hash_file` name files that hold the values instead, for example those of a secret manager; relative paths start at the directory of `telegram-api.conf`. The file is read at start. If it is invalid, the error is logged and the credentials of the build are used. The options `--client-id` and `--client-secret` win over the file.

#### Meson options

| Option | Values (default first) | Meaning |
| --- | --- | --- |
| `profile` | `default`, `development` | `development` is the Devel build (a `-devel` version, the automation actions of the end-to-end tests) |
| `tg_api_id`, `tg_api_hash` | the credentials of the build | [Telegram API credentials](https://my.telegram.org/) |
| `tdlib-backend` | `pkg-config`, `local-tdlib`, `download-tdlib` | how TDLib is found: the system one, a prefix (`local-tdlib-path`) or a download at build time |
| `local-tdlib-path` | a prefix | where TDLib is installed (with `local-tdlib`) |
| `tdlib-static` | `false`, `true` | link TDLib statically |
| `sticker-renderer` | `system`, `bundled` | the system libtlottie or tlottie built into the binary |

## Contribution

Any type of participation is encouraged: bug reports and feature requests ([issues](https://github.com/vitlav/paper-plane/issues)), code, translations ([our weblate project](https://hosted.weblate.org/engage/paper-plane)), design and art ([the design repository](https://github.com/paper-plane-developers/paper-plane-designs)).

How to propose a change, the style of the code and the commits, and how to run the tests are in [CONTRIBUTING.md](CONTRIBUTING.md).

## Acknowledgment

Paper Plane was created by the [Paper Plane developers](https://github.com/paper-plane-developers/paper-plane); the forks of [aleks-demin](https://github.com/aleks-demin/paper-plane) and [antono](https://github.com/antono/paper-plane) carried it on and their work is part of this line.

The general code architecture was heavily inspired by [Fractal](https://gitlab.gnome.org/GNOME/fractal).

Also, some logic is inspired by [Telegram X](https://github.com/TGX-Android/Telegram-X), which helps to understand how to use some TDLib features correctly and to their fullest potential.
