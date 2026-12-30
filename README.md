# Tomis

A native desktop app for managing containers. It works with Docker and Podman
on Linux, Windows and macOS.

Tomis is at an early stage. So far it finds the engines on the machine, keeps a
live list of containers, creates, starts, stops and removes them, and shows
their logs, their settings, a terminal and charts of what they use. It also
lists, pulls and removes images, lists and removes volumes and networks, brings
Compose projects up and down, and controls pods and Podman machines.

## Building

Tomis needs the Rust version in `rust-toolchain.toml`, which `rustup` installs
by itself. On Debian and Ubuntu, `packaging/linux-build-deps.sh` installs the
system libraries.

    cargo run -p tomis

`packaging/package.sh` builds the installers for the system it runs on.

## Testing

    cargo test --workspace

Two more suites need a running engine and an image that contains `sh`. They
label everything they create and remove only that.

    export TOMIS_TEST_IMAGE=docker.io/library/alpine:3
    podman pull "$TOMIS_TEST_IMAGE"     # or: docker pull
    cargo test -p tomis-engine --test live -- --ignored
    cargo test -p tomis --test tour     # screenshots go to target/tour

## Layout

- `crates/tomis-engine` finds engines and talks to them. It has no UI code.
- `crates/tomis-terminal` is the terminal emulator view.
- `crates/tomis-app` is the app.
- `crates/tomis-testing` creates throwaway containers for tests.

## Licence

Either the [MIT licence](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE), at your option.
