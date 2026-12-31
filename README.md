# Tomis

A native desktop app for managing containers. It works with Docker and Podman
on Linux, Windows and macOS.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/containers-dark.png">
  <img alt="A list of running containers, with charts of what one of them uses" src="docs/containers.png">
</picture>

- **Containers:** create, start, stop, pause and remove them, and see their
  logs, settings, files, a terminal and charts of what they use.
- **Images, volumes and networks:** list and remove them, pull images, and see
  the files of volumes and images, and the layers those of an image came from.
- **Compose:** see the projects that exist, and bring one up or down from its
  file. Single services can be pulled and brought up too. This needs Docker
  Compose or podman-compose.
- **Podman:** pods, and Podman machines.

Tomis finds the engines on your computer by itself, and `DOCKER_HOST` too if
it's set. It asks before it removes anything, and it collects no data. It can't
yet use engines on other computers, sign in to registries or build images.

Tomis is new. It has been used on Linux x64 with Podman; the other systems and
Docker have had much less testing, so please report what doesn't work.

## Installing

Download the file for your system from the [releases](../../releases) page.
`SHA256SUMS` there lists the checksums.

### Linux (x64, arm64)

Tomis needs a graphics driver with Vulkan, and Ubuntu 24.04, Debian 13 or
anything as recent.

- **Debian and Ubuntu:** `sudo apt install ./tomis_*.deb`
- **Arch Linux (x64):** `sudo pacman -U tomis-*.pkg.tar.zst`
- **AppImage:** make it executable with `chmod +x tomis_*.AppImage`, and run it.
  On Wayland its window has the icon of Tomis only once the AppImage is in your
  apps menu, which a tool such as AppImageLauncher or Gear Lever does.
- **Anything else:** unpack the archive into your home folder with
  `tar xzf tomis_*.tar.gz --strip-components=1 -C ~/.local`

For Podman, turn on its socket: `systemctl --user enable --now podman.socket`

### Windows (x64, arm64)

Run the installer. It isn't signed, so Windows may say that it protected your
PC. Choose **More info**, then **Run anyway**.

### macOS (Apple silicon, macOS 12 or later)

Open the `.dmg` and drag Tomis to Applications. It isn't signed by a registered
developer, so macOS refuses to open it the first time. After that:

1. Open **System Settings > Privacy & Security**.
2. Scroll down to the message about Tomis and choose **Open Anyway**.

## Settings

Tomis reads `settings.json` when it starts, and changes it when you change
something in the app. It can have comments and trailing commas, and Tomis keeps
them. It's in:

- **Linux:** `~/.config/tomis`, or `$XDG_CONFIG_HOME/tomis` if that's set
- **Windows:** `%APPDATA%\Tomis`
- **macOS:** `~/Library/Application Support/Tomis`

There's no file until something has changed. These are the usual settings:

```jsonc
{
  // Names of fonts, or null for the usual ones.
  "fonts": {
    "application": null,
    // For logs, commands, files and the terminal.
    "monospace": null
  },
  "sidebar": {
    "collapsed": false,
    // When it's collapsed. The other one is "small".
    "icon_size": "normal",
    // When it's expanded, from 150 to 360.
    "width": 200
  },
  // Or "light" or "dark".
  "theme_mode": "system"
}
```

Tomis asks GitHub for its latest version at most once every 24 hours, unless you
check for updates yourself in the settings. It keeps the time and the answer in
`state.json`, in the same folder.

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

## Licence

Either the [MIT licence](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE), at your option.
