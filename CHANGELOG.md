# Changelog

Each release's notes on GitHub are its section here. Every point stays on one
line, because GitHub would show the line breaks.

## Unreleased

- With podman-compose, a project also shows the services that are in a profile, and each of them can be pulled or brought up by itself.
- Taking a project down also removes the containers of services that are in a profile. They were left running before.
- The daily check for updates can be turned off in the settings. The button there still checks at any time.

## 0.3.1 - 2026-12-31

- On Windows, the app has its icon in the taskbar, the Start menu and Explorer.
- On Linux with X11, the window has its icon even if Tomis isn't installed, as with the AppImage.
- On macOS, the icon is sharp on Retina displays.

## 0.3.0 - 2026-12-31

- A button at the bottom of the sidebar opens the settings.
- The fonts can be chosen there, both the one of the app and the one of logs, commands, files and the terminal.
- The theme mode is chosen there too, instead of in the title bar. It was called the theme before, also in the settings file, so it has to be chosen again.
- The settings also show the version, the author, and links to the source code and the issues on GitHub.
- A project shows all the services in its Compose file, also those without a container, and each of them can be pulled or brought up by itself.
- Tomis checks for updates once a day. If there's a newer version, an icon next to the version in the status bar opens its page on GitHub.
- The settings show the latest version as well, and a button there checks for updates at any time.
- What a command prints for a project or a Podman machine can be closed. It comes back if the command fails.

## 0.2.0 - 2026-12-31

- The sidebar can be resized with the mouse, and collapsed to its icons. Double-clicking its edge does that as well, and brings the names back.
- A bar at the bottom of the window has the engine, which was in the title bar, a button that collapses the sidebar, and the version of Tomis.
- An image's new Layers tab shows the steps it was built in, how much each of them added, and which files they added, changed or deleted.
- An image's new Files tab shows the files its containers start with, how large they are, and the step that wrote each of them.
- A container's new Files tab shows the files in it, and which of them it added, changed or deleted since it was created.
- A volume's new Files tab shows the files in it and how large they are.
- The theme can be light, dark or the same as the system's. A button in the title bar changes it.
- The theme and what the sidebar looks like are kept in a settings file, so they're the same the next time.

## 0.1.0 - 2026-12-30

The first release of Tomis, a native desktop app for managing containers with Docker and Podman on Linux, Windows and macOS.

### Engines

- Finds Docker and Podman by itself, through Docker contexts, Podman machines and `DOCKER_HOST`.
- Switches between engines from the title bar, and reconnects when one stops answering.
- Suggests how to start an engine when none is running.

### Containers

- Lists containers, sorted and filtered as you like, and follows changes as they happen.
- Starts, stops, restarts, pauses, kills and removes them.
- Creates them from a form with ports, variables, folders, volumes, a network and limits, and shows the same thing as a command.
- Shows a container's settings, its logs with search, and charts of its CPU, memory, network and disk use.
- Opens a terminal in a running container, with scrollback and copying.

### Images, volumes and networks

- Lists them with the containers that use them, and shows their details.
- Removes them one by one, or all that are unused, after showing exactly what goes.
- Pulls images, with progress for every layer.

### Compose and Podman

- Lists Compose projects, and brings one up or down from its file. This needs Docker Compose or podman-compose.
- Manages pods and Podman machines.

### Known limits

- Tomis can't yet use engines on other computers, sign in to registries or build images.
- It has been used on Linux x64 with Podman. The other systems and Docker have had much less testing.
- The Windows and macOS apps aren't signed by a registered developer, so both systems warn about them the first time.
