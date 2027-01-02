# Paper Plane on Android (prototype)

GTK has had an experimental Android backend since 4.17.4. Paper Plane is
packed into an APK with [pixiewood](https://github.com/sp1ritCS/gtk-android-builder),
which builds GLib, GTK and libadwaita from source for every ABI, runs the
Meson build of this repository as a cross build, and generates the Gradle
project of the APK.

## What is left out

The Android build turns off four Cargo features, whose libraries have no
Android port yet:

| Feature     | Library                      | Without it                         |
|-------------|------------------------------|------------------------------------|
| `player`    | GStreamer, gst-plugin-gtk4   | media fail to play                 |
| `mini-apps` | WebKitGTK                    | a dialog says they are unavailable |
| `maps`      | libshumate                   | a placeholder with the coordinates |
| `speech`    | GStreamer, libsoup           | no dictation; only Telegram transcribes voice messages |

Translations are off as well: the GLib subproject provides proxy-libintl,
which returns the untranslated strings.

## How the build works

- `src/main.rs`: on Android the crate has no Rust `main`; it exports a C
  `main`, which the activity of GTK calls after loading the library. The
  resources are built into the library.
- `src/meson.build`: with an Android host, Cargo links the binary as a
  shared library (`cargo rustc -- -C link-arg=-shared`; rustc cannot build
  a binary as a `cdylib` too) with the compilers of the NDK, against the
  pkg-config files of the subprojects, and the library is installed as
  `libpaperplane.so` with `libtdjson.so` and `libc++_shared.so`.
- `src/android_intl.rs`: proxy-libintl renames the libintl functions in its
  header, which Rust does not see, so the usual names forward to it.
- `build-aux/android/android.cross`: no pkg-config for the host machine,
  else the libraries of the dev shell (built for the build machine) are
  found instead of the subprojects.
- Android differs from a desktop in a few ways that `src/main.rs` and the
  build make up for: no `HOME`, `XDG_CACHE_HOME`, `TMPDIR` nor `LANG` (they
  are set from the internal directory of the application and the locale of
  the system), standard output and error go to logcat (tag `paperplane`),
  the back button closes the window (it goes back a step, else the
  application goes to the background), the thread of GTK has a stack of
  about 1 MiB (the Rust code is built with `opt-level=1`), there is no icon
  theme (the symbolic icons of Adwaita are packed) and no SVG loader of
  gdk-pixbuf (GtkSvg draws the SVG files of the resources).
- TDLib and libvpx are built beforehand, into `_android/deps/<abi>`:
  `build-tdlib.sh` (the scripts of TDLib's `example/android`) and
  `build-vpx.sh`.

## Building

Everything runs in the `android` dev shell of the flake, which has the
Android SDK (its license is accepted there), the NDK, Java 17, pixiewood's
Perl modules and rustup:

```sh
nix develop .#android
rustup toolchain install stable
rustup target add aarch64-linux-android x86_64-linux-android

git clone https://github.com/sp1ritCS/gtk-android-builder _android/pixiewood

build-aux/android/build-tdlib.sh
build-aux/android/build-vpx.sh

_android/pixiewood/pixiewood prepare -s "$ANDROID_HOME" build-aux/android/pixiewood.xml
build-aux/android/patch-subprojects.sh
_android/pixiewood/pixiewood generate
build-aux/android/patch-project.py
_android/pixiewood/pixiewood build
```

The APK is then in `.pixiewood/android/app/build/outputs/apk/`.

`pixiewood.xml` builds the development profile. A release build, without
the stripes of the development profile and with the Rust code optimized
(it takes much longer), is prepared with `--release` and the default
profile, then signed:

```sh
_android/pixiewood/pixiewood prepare --release -s "$ANDROID_HOME" build-aux/android/pixiewood.xml
build-aux/android/patch-subprojects.sh
for a in aarch64 x86_64; do meson configure .pixiewood/bin-$a -Dprofile=default; done
_android/pixiewood/pixiewood generate
build-aux/android/patch-project.py
_android/pixiewood/pixiewood build
build-aux/android/sign-release.sh
adb install -r .pixiewood/android/app/build/outputs/apk/release/app-arm64-v8a-release.apk
```

`sign-release.sh` signs with the debug key of the SDK by default, so the
release installs over a debug build and keeps its data; `KEYSTORE`,
`KEYSTORE_PASS` and `KEY_ALIAS` name another key.
Every library is linked for pages of 16 KiB, which Android 15 and later ask
for (`android.cross` for the subprojects, `src/meson.build` for the Rust
code; TDLib's build aligns its own). A build directory set up before needs
the new link arguments once:

```sh
for a in aarch64 x86_64; do
  meson configure .pixiewood/bin-$a \
    '-Dc_link_args=["-Wl,--build-id=sha1","-Wl,-z,max-page-size=16384"]' \
    '-Dcpp_link_args=["-Wl,--build-id=sha1","-Wl,-z,max-page-size=16384"]'
done
```

`build-aux/android/check-alignment.sh` checks the APKs that were built.

`patch-subprojects.sh` applies `patches/` to the subprojects pixiewood
downloaded, as pixiewood takes patches only from its own directory:
`gtk-android-fling.patch` makes flings travel as far as on Android (GTK's
exponential deceleration goes two to three times shorter for fast flicks)
and measures their velocity over the last 100 ms, as Android does.
`gtk-android-ime-focus.patch` tells Android when no text field has the focus
any more: it showed the keyboard over the chat list otherwise, when the
application was opened again.

`patch-project.py` adds the Java part of Paper Plane (`java/`, `res/`) and
its entries of the manifest to the Gradle project `pixiewood generate` made.

## Notifications

GLib has no notification backend for Android, so `src/android_notifications.rs`
shows them with the classes of `java/`, through JNI. Messages come over the
connection of TDLib, as push messages would need the services of Google and a
server: with *Run in Background* on, a foreground service keeps the
application running, with a silent notification that Android requires, and
starts again with the device. Android asks for the permission to notify after
the login.

## The icon

The launcher icon is the icon of the desktop (`data/icons`), on the blue of
GNOME, and the symbolic icon for the themed icons of Android 13 and later.
`svg-to-avd.py` converts them to the vector drawables `pixiewood.xml` takes;
after a change of the icons:

```sh
build-aux/android/svg-to-avd.py data/icons/app.drey.PaperPlane.svg 50 \
  > build-aux/android/icon-foreground.xml
build-aux/android/svg-to-avd.py --color '#FFFFFF' \
  data/icons/app.drey.PaperPlane-symbolic.svg 40 \
  > build-aux/android/icon-monochrome.xml
_android/pixiewood/pixiewood generate
build-aux/android/patch-project.py
```

## Trying it

The `android-emulator` dev shell has the emulator and an x86_64 image:

```sh
nix develop .#android-emulator
avdmanager create avd -n paper-plane -k "system-images;android-36;google_apis;x86_64" -d pixel_7
emulator -avd paper-plane &
adb install .pixiewood/android/app/build/outputs/apk/debug/app-x86_64-debug.apk
adb logcat -s paperplane:* DLTD:* AndroidRuntime:E DEBUG:F
```

## Known gaps

- The chat background has no animated gradient: the renderer of GTK on
  Android does not support GL shaders (the snow neither).
- The debug APK is about 440 MB (the debug Rust library is 260 MB).
- The API credentials are the test ones, which log in with no QR code
  (`API_ID_PUBLISHED_FLOOD`): set `-Dtg_api_id` and `-Dtg_api_hash` with
  `meson configure` for that.
- The file chooser is untested.
