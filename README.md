<img alt="" src="packaging/icons/tomis.svg" width="96" height="96">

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
  the files of volumes and images, and the layers of images.
- **Compose:** see the projects that exist, with their logs and what they use,
  bring one up or down, or bring up a single service. This needs Docker Compose
  or podman-compose.
- **Podman:** pods, and Podman machines.
- **Terminals:** on your computer too, in a panel at the bottom that
  Ctrl+` shows and hides. From a project, they start in its folder.

Tomis finds the engines on your computer by itself, and `DOCKER_HOST` too if
it's set. It asks before it removes anything, and it collects no data. It can't
yet use engines on other computers, sign in to registries or build images.

Tomis is new. It has been used on Linux x64 with Podman; the other systems and
Docker have had much less testing, so please [report](../../issues) what doesn't
work.

## Installing

Download the file for your system from the [releases](../../releases) page.
`SHA256SUMS` there lists the checksums. [CHANGELOG.md](CHANGELOG.md) says what's
new in each version.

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
  "$schema": "https://raw.githubusercontent.com/alumni/tomis/refs/heads/main/schemas/settings.schema.json",
  // Whether to do it once a day.
  "check_for_updates": true,
  // Names of fonts, or null for the usual ones.
  "fonts": {
    "application": null,
    // For logs, commands, files and the terminal.
    "monospace": null
  },
  "sidebar": {
    "collapsed": false,
    // Or "small".
    "icon_size": "normal"
  },
  // Or "light" or "dark".
  "theme_mode": "system",
  "tray": {
    // Whether to stay there when the window is closed.
    "keep_running": true,
    "show_icon": true
  }
}
```

Tomis asks GitHub for its latest version once a day, which you can turn off in
the settings.

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) says how to build, test and release Tomis.

## Licence

Either the [MIT licence](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE), at your option.
