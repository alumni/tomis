# Contributing

## Building

Tomis needs the Rust version in `rust-toolchain.toml`, which `rustup` installs
by itself. On Debian and Ubuntu, `packaging/linux-build-deps.sh` installs the
system libraries.

    cargo run -p tomis

`packaging/package.sh` builds the installers for the system it runs on. It needs
Python 3 and `cargo install cargo-packager --version 0.11.8 --locked`. The Arch
Linux package is only built where there's `makepkg`.

## Testing

    cargo test --workspace

Two more suites need a running engine and an image that contains `sh`. They
label everything they create and remove only that.

    export TOMIS_TEST_IMAGE=docker.io/library/alpine:3
    podman pull "$TOMIS_TEST_IMAGE"     # or: docker pull
    cargo test -p tomis-engine --test live -- --ignored
    cargo test -p tomis --test tour     # screenshots go to target/tour

The Compose test is skipped if there's no Compose tool, unless
`TOMIS_TEST_COMPOSE` is set. `cargo test -p tomis --test tour -- readme` makes
the pictures in `docs`; it needs `shop-web` and similar names to be free.

## Schemas

After changing what's in `settings.json` or `state.json`, update `schemas`:

    TOMIS_UPDATE_SCHEMAS=1 cargo test -p tomis schema

## Releasing

Set the version in `Cargo.toml`, describe it in `CHANGELOG.md` and push both to
`main`. Once CI has passed there, push a tag such as `v0.1.0`. The workflow
builds the installers for every system and publishes them as a release, with
that part of the changelog as its notes.

## Layout

- `crates/tomis-engine` finds engines and talks to them. It has no UI code.
- `crates/tomis-terminal` is the terminal emulator view.
- `crates/tomis-app` is the app.
- `crates/tomis-testing` creates throwaway containers for tests.
