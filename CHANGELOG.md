# Changelog

## 0.7.0 - 2027-01-02

- The icon in the title bar is in one colour, that of the name next to it.
- Tomis has an icon in the tray, and keeps running when its window is closed, along with downloads, Compose jobs and the terminals at the bottom. What goes wrong meanwhile is shown in the next window. The icon's menu shows the window again or quits. A new setting turns this off, and without a tray, closing the window still quits.
- The image that a new container needs is listed with the other downloads while it's downloaded, and can be stopped there.
- Tomis can start in the tray at login. It's off unless it's turned on in the settings.
- Starting Tomis while it's running brings its window to the front instead of opening another. On Wayland, the desktop may only point the window out.
- The right-click menu of an Inspect or Configuration tab no longer lists “Go to Definition” and “Show Code Actions”, which did nothing.
- The right-click menu of a text field shows Ctrl+V for Paste instead of Shift+Insert. Both still work.
- If the daily check for updates fails, as it can right after a login, Tomis tries again within the hour instead of the next day.

## 0.6.0 - 2027-01-02

- The lists of containers, projects, images and so on are in the sidebar, next to its icons. What's selected has the rest of the window for its details, with only the terminals below.
- A click on an icon in the sidebar shows its list, and another click hides it. The button for that in the status bar is gone.
- Each row of a list has the name and, below it, what's most worth knowing. A menu above the list sorts it.
- The containers of a Compose project or a pod are listed under its name, which a click collapses. A button above the list turns that off.
- The images are listed under their repository. A menu above the list puts them under their registry instead, or under both, or turns that off.
- The registry and the tag of an image are fainter than the rest of its name, where the name has more than one of them.
- A dot before an image says that a container uses it, and a ring that none does.
- A button copies a container's image, and an image's ID or one of its names.
- The text in an Overview tab can be selected and copied.
- The `icon_size` setting also applies while the sidebar is expanded. A right click on the sidebar's icons changes it, and dragging the sidebar's edge no longer does.
- The corner where the sidebar meets the panel with the terminals can be dragged, which resizes both.
- The version is in the title bar, next to the name, instead of in the status bar.
- If there's a newer version, the status bar says so next to the icon that opens its page.

## 0.5.0 - 2027-01-01

- A panel at the bottom of the window has terminals on this computer, in tabs. A button in the status bar and Ctrl+` show and hide it. A project can open one in its folder, and new ones start there while a project is selected.
- Tab and Shift+Tab in a terminal go to the program in it, such as a shell that completes names. They moved to the next button before.
- Programs in a terminal that use the mouse, such as editors and file managers, get its clicks and movements. Holding Shift selects text as before.
- A terminal's tab shows the title that the program in it sets, which for most shells is the folder they're in. Until there is one, it shows the folder the terminal started in.
- The middle mouse button closes a terminal's tab.
- The panel with the terminals is as high the next time as it was left.
- The schemas of the settings and state files point out names they don't know, such as a misspelt setting. Tomis itself still skips those.

## 0.4.0 - 2027-01-01

- With podman-compose, a project also shows the services that are in a profile, and each of them can be pulled or brought up by itself.
- Taking a project down also removes the containers of services that are in a profile. They were left running before.
- The daily check for updates can be turned off in the settings. The button there still checks at any time.
- A project's new Logs tab shows what all its services print, in the order of time. It can be searched and narrowed down to some of the services.
- A project's new Stats tab shows how much CPU, memory, network and disk each service uses, and all of them together.
- A project's new Resources tab lists its volumes, networks and images, and leads to them.
- A project's new Configuration tab shows its Compose files put together, with variables filled in. Secrets that come from variables can be read there.
- Each service of a project shows its image, its profiles and its ports, which open in the browser. Its container can be started, stopped and restarted there, and its logs or a terminal are one click away.
- A project can be brought up with options: recreate all containers, get newer images, start profiles, and remove the containers of services that aren't in its files any more.
- A project's folder and Compose files can be opened with the system's own apps.
- Projects stay in the list after Tomis is closed or another engine is used, even if they have no containers.
- A port that's only published on one address shows that address.
- Opening a project leads straight to the system's file dialog, which only shows YAML files. On Linux and Windows, it can be switched to all files.
- The settings file has a schema, so editors can suggest settings and point out mistakes.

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
