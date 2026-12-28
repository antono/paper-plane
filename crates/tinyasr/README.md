# tinyasr

Speech recognition without dependencies, by dkaraush:
<https://github.com/dkaraush/tinyasr>, commit
`39021c5372df3d311c9968583c60331e03ab097b`, GPL-3.0-or-later.

A copy of `src/` and `LICENSE`: the repository also has the models, about
2 GB with its history, which is too much for a git dependency. The sources are
not changed; `Cargo.toml` lacks the static library and the release profile
and turns the lints off, and `.rustfmt.toml` keeps the format. To update,
copy both again and check that the models in `src/speech/catalog.rs` can still
be read (the test `real_speech_is_recognized`).
