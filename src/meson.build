subdir('ui')

global_conf = configuration_data()
global_conf.set_quoted('APP_ID', application_id)
global_conf.set_quoted('PKGDATADIR', pkgdatadir)
global_conf.set_quoted('PROFILE', profile)
global_conf.set_quoted('VERSION', version + version_suffix)
global_conf.set_quoted('GETTEXT_PACKAGE', gettext_package)
global_conf.set_quoted('LOCALEDIR', localedir)
global_conf.set('TG_API_ID', tg_api_id)
global_conf.set_quoted('TG_API_HASH', tg_api_hash)
config = configure_file(
  input: 'config.rs.in',
  output: 'config.rs',
  configuration: global_conf
)
# Copy the config.rs output to the source directory.
run_command(
  'cp',
  meson.project_build_root() / 'src' / 'config.rs',
  meson.project_source_root() / 'src' / 'config.rs',
  check: true
)

cargo_options = [ '--manifest-path', meson.project_source_root() / 'Cargo.toml' ]
cargo_options += [ '--target-dir', meson.project_build_root() / 'src' ]

if get_option('profile') == 'default'
  cargo_options += [ '--release' ]
  rust_target = 'release'
  message('Building in release mode')
else
  rust_target = 'debug'
  message('Building in debug mode')
endif

# Select how TDLib is located at build time.
# - "pkg-config" (default): locates a system-installed TDLib via pkg-config
#   (offline; distributions, and the Flatpak, which builds its own TDLib).
# - "local-tdlib": the TDLib installed into local-tdlib-path (offline; the
#   Flatpak, and a single binary with -Dtdlib-static=true).
# - "download-tdlib": fetches a prebuilt TDLib binary from GitHub (needs network).
#
# Select where tlottie, the renderer of animated stickers, comes from.
# - "system" (default): the system libtlottie, found with pkg-config.
# - "bundled": the tlottie crate, built into the binary.
#
# The default features of Cargo.toml (a self-contained binary) are not used,
# so that both choices are explicit.
if get_option('tdlib-backend') == 'pkg-config'
  tdlib_feature = 'pkg-config'
elif get_option('tdlib-backend') == 'local-tdlib'
  tdlib_feature = 'local-tdlib'
else
  tdlib_feature = 'download-tdlib'
endif
if get_option('tdlib-static')
  tdlib_feature += ',static-tdlib'
endif
if get_option('sticker-renderer') == 'system'
  renderer_feature = 'tlottie'
else
  renderer_feature = 'tlottie-bundled'
endif
# The player, Mini Apps, maps and speech recognition are left out only by the
# Android build (build-aux/android), whose platform lacks GStreamer,
# WebKitGTK, libshumate and libsoup for now.
cargo_features = [
  '--no-default-features',
  '--features', tdlib_feature + ',' + renderer_feature + ',player,mini-apps,maps,speech',
]
cargo_options_android = cargo_options
cargo_options += cargo_features

cargo_env = [ 'CARGO_HOME=' + meson.project_build_root() / 'cargo-home' ]
if get_option('tdlib-backend') == 'local-tdlib'
  cargo_env += [ 'LOCAL_TDLIB_PATH=' + local_tdlib_path ]
endif

if android
  # A shared library that the activity of GTK loads and calls the C main of
  # (src/main.rs), for the ABI of this build directory. pixiewood packs the
  # libraries of libdir into the APK.
  abi = {'aarch64': 'arm64-v8a', 'x86_64': 'x86_64'}[host_machine.cpu_family()]
  rust_triple = host_machine.cpu_family() + '-linux-android'
  triple_env = rust_triple.to_upper().underscorify()
  android_deps = get_option('android-deps')
  if android_deps == ''
    android_deps = meson.project_source_root() / '_android/deps'
  endif
  deps_prefix = android_deps / abi
  cc = meson.get_compiler('c').cmd_array()[0]
  cxx = meson.get_compiler('cpp').cmd_array()[0]
  # Cargo links against the libraries of the subprojects, so they are built
  # first.
  android_libs = [
    subproject('gtk').get_variable('libgtk'),
    subproject('libadwaita').get_variable('libadwaita'),
  ]

  # The CARGO_HOME of the user: the crates are shared by the build
  # directories of all the ABIs.
  android_env = [
    'CARGO_TARGET_' + triple_env + '_LINKER=' + cc,
    'CC_' + rust_triple.underscorify() + '=' + cc,
    'CXX_' + rust_triple.underscorify() + '=' + cxx,
    'AR_' + rust_triple.underscorify() + '=' + import('fs').parent(cc) / 'llvm-ar',
    # The libc++ of the NDK, shipped with the library (see below)
    'CXXSTDLIB=c++_shared',
    # The pkg-config files of the GTK, libadwaita and GLib of the
    # subprojects of this build directory, and none of the build machine
    'PKG_CONFIG_ALLOW_CROSS=1',
    'PKG_CONFIG_PATH=',
    'PKG_CONFIG_LIBDIR=' + meson.project_build_root() / 'meson-uninstalled',
    'LOCAL_TDLIB_PATH=' + deps_prefix,
    'TDLIB_RS_TL_FILE=' + meson.project_source_root() / 'crates/tdlib-rs/tl/api_1.8.71.tl',
    'VPX_LIB_DIR=' + deps_prefix / 'lib',
    'VPX_INCLUDE_DIR=' + deps_prefix / 'include',
    'VPX_VERSION=1.15.0',
    'VPX_STATIC=1',
    # proxy-libintl of the GLib subproject (its wrap names the directory
    # after the version), which GLib links as well: no translations yet
    'GETTEXT_DIR=' + meson.project_build_root() / 'subprojects/proxy-libintl-0.5',
    'GETTEXT_LIB_DIR=' + meson.project_build_root() / 'subprojects/proxy-libintl-0.5',
    'GETTEXT_INCLUDE_DIR=' + meson.project_source_root() / 'subprojects/proxy-libintl-0.5',
    # The resources are built into the library
    'PAPER_PLANE_RESOURCES=' + meson.project_build_root() / 'data/resources/resources.gresource',
    'PAPER_PLANE_UI_RESOURCES=' + meson.current_build_dir() / 'ui/ui-resources.gresource',
    # Line tables are enough for the backtraces of the prototype, and keep
    # the debug library small
    'CARGO_PROFILE_DEV_DEBUG=line-tables-only',
    # The thread of GTK on Android has the default stack of bionic (about
    # 1 MiB, not the 8 MiB of a main thread): the frames of unoptimized code,
    # as of the handling of the updates of TDLib, overflow it.
    'CARGO_PROFILE_DEV_OPT_LEVEL=1',
  ]
  android_features = [
    '--no-default-features',
    '--features', 'local-tdlib,tlottie-bundled',
  ]

  custom_target(
    'paperplane',
    build_by_default: true,
    build_always_stale: true,
    output: 'libpaperplane.so',
    console: true,
    install: true,
    install_dir: get_option('libdir'),
    depends: [resources, ui_resources, android_libs],
    command: [
      'env', android_env,
      cargo, 'rustc',
      '--target', rust_triple,
      '--bin', meson.project_name(),
      cargo_options_android,
      android_features,
      # rustc cannot build the binary as a cdylib as well, so it is linked
      # as a shared library: src/main.rs exports the C main then.
      # Pages of 16 KiB, as the subprojects (build-aux/android/android.cross).
      '--', '-C', 'link-arg=-shared',
      '-C', 'link-arg=-Wl,-z,max-page-size=16384',
      '&&',
      'cp', 'src' / rust_triple / rust_target / meson.project_name(), '@OUTPUT@',
    ]
  )

  install_data(deps_prefix / 'lib' / 'libtdjson.so', install_dir: get_option('libdir'))
  install_data(
    meson.get_external_property('sys_root', '') / 'usr/lib' / rust_triple / 'libc++_shared.so',
    install_dir: get_option('libdir'),
  )

  # Android has no icon theme: the symbolic icons of Adwaita, which the
  # interface of GTK, libadwaita and Paper Plane uses, from the android dev
  # shell of the flake.
  adwaita_icons = run_command('sh', '-c', 'echo "$ADWAITA_ICON_THEME"', check: true).stdout().strip()
  if adwaita_icons == ''
    error('ADWAITA_ICON_THEME is not set: build in the android dev shell of the flake')
  endif
  install_data(adwaita_icons / 'index.theme', install_dir: get_option('datadir') / 'icons/Adwaita', install_tag: 'runtime')
  install_subdir(adwaita_icons / 'symbolic', install_dir: get_option('datadir') / 'icons/Adwaita', install_tag: 'runtime')
  subdir_done()
endif

custom_target(
  'cargo-build',
  build_by_default: true,
  build_always_stale: true,
  output: meson.project_name(),
  console: true,
  install: true,
  install_dir: bindir,
  depends: resources,
  command: [
    'env',
    cargo_env,
    cargo, 'build',
    cargo_options,
    '&&',
    'cp', 'src' / rust_target / meson.project_name(), '@OUTPUT@',
  ]
)

cargo = find_program('cargo', required: true)
cargo_target_dir = meson.project_build_root() / 'target'
cargo_home = meson.project_build_root() / 'cargo-home'
manifest_path = meson.project_source_root() / 'Cargo.toml'
test (
  'clippy',
  cargo,
  args: [
    'clippy',
    '--manifest-path=@0@'.format(manifest_path),
    '--target-dir=@0@'.format(cargo_target_dir),
    cargo_features,
    '--',
    '-D',
    'warnings',
  ],
  # PATH and LIBCLANG_PATH come from the environment (the build-options of
  # the Flatpak manifest, or the environment of the build).
  env: cargo_env,
  timeout: 300, # Give cargo more time
)

# Checks of the GtkBuilder files against the GTK and libadwaita of the system:
# without a patched GTK, an unknown property only shows up as a critical
# warning when the widget is created, and the widget then panics.
python3 = find_program('python3', required: false)
if python3.found()
  test(
    'validate-ui',
    python3,
    args: [
      meson.project_source_root() / 'build-aux' / 'validate-ui.py',
      meson.current_source_dir() / 'ui',
      meson.current_build_dir() / 'ui',
      meson.project_build_root() / 'data' / 'resources',
    ],
    depends: [resources, ui_resources],
    suite: 'ui',
  )
endif

# Unit tests, among them the one that builds every widget template (it needs
# a display and is skipped without one).
test(
  'cargo-test',
  cargo,
  args: [
    'test',
    '--manifest-path=@0@'.format(manifest_path),
    '--target-dir=@0@'.format(meson.project_build_root() / 'src'),
    cargo_features,
    '--',
    '--test-threads=1',
    '--nocapture',
  ],
  env: cargo_env + [
    'PAPER_PLANE_RESOURCES=@0@'.format(meson.project_build_root() / 'data' / 'resources' / 'resources.gresource'),
    'PAPER_PLANE_UI_RESOURCES=@0@'.format(meson.current_build_dir() / 'ui' / 'ui-resources.gresource'),
    'PAPER_PLANE_SCHEMA_DIR=@0@'.format(meson.project_build_root() / 'data'),
    # Widgets that read the settings find the schema of the build directory,
    # and nothing is written to the settings of the user.
    'GSETTINGS_SCHEMA_DIR=@0@'.format(meson.project_build_root() / 'data'),
    'GSETTINGS_BACKEND=memory',
  ],
  depends: [resources, ui_resources, compiled_schemas],
  suite: 'ui',
  timeout: 1800,
)
