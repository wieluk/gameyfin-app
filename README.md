# gameyfin-app

gameyfin-app is a client for [Gameyfin](https://github.com/gameyfin/gameyfin) on Windows and Linux,
with an experimental version for Macs with Apple Silicon. Browse your server's library, download
and install games, play them, and keep your saves in sync between PCs.

## Features

- **Library**: search, filters, sorting, favorites, collections, photos and trailers. Stays usable
  offline.
- **Downloads**: a queue you can reorder, a speed limit and optional auto install.
- **Installing**: unpacks archives (including password protected ones), runs setup programs,
  finds the game's executable and uninstalls cleanly.
- **Storage**: several games folders, what takes up space on each drive, and moving games between
  them.
- **Playing**: playtime tracking, and a readable reason when a game crashes on start.
- **Windows games on Linux**: Proton through umu with per-title fixes, optional GE-Proton and
  Proton-CachyOS, and Gameyfin's own Wine as a fallback, all downloaded when needed. Per-game
  launch options, prefixes and winetricks.
- **Mac games on a Mac**: installs apps from archives, disk images and packages. Windows games do
  not run there yet.
- **Save sync**: saves are backed up with [Ludusavi](https://github.com/mtkennerly/ludusavi)
  after you play and restored before you start. They can be kept on the Gameyfin server,
  in a folder or on a WebDAV share, with version history, conflict handling and
  Windows/Proton interchange.
- **Shortcuts**: applications menu, desktop and Steam.
- **Controller support**: navigation by gamepad and a large layout for the sofa.
- **Desktop integration**: tray icon, start with login, notifications, taskbar progress and
  automatic updates.

## Server support

The app works with [Gameyfin](https://github.com/gameyfin/gameyfin) 2.4 and newer. Some features
need a newer server:

- **2.6**: staying signed in past the server's four-hour session
- **2.6.1**: resuming a paused download and noticing a replaced file without a server scan, for
  games that are a single file
- **2.8**: filtering by series

**Save sync to the server** is not part of Gameyfin. It needs the server image
`ghcr.io/wieluk/gameyfin:gameyfin-app`, built from the `integration/gameyfin-app` branch of
[this fork](https://github.com/wieluk/gameyfin). A folder or WebDAV share works with any server.

## Screenshots

| Library | Game details |
| --- | --- |
| ![Library](assets/screenshots/library.png) | ![Game details](assets/screenshots/game-details.png) |
| **Saves** | **Installed games** |
| ![Saves](assets/screenshots/saves.png) | ![Installed games](assets/screenshots/installed.png) |
| **Downloads** | **Proton and launch settings** |
| ![Downloads](assets/screenshots/downloads.png) | ![Proton and launch settings](assets/screenshots/proton.png) |

## Install

Download a build from the [releases](https://github.com/wieluk/gameyfin-app/releases) page:
`.exe` for Windows, `.deb`, `.rpm` or `.flatpak` for Linux, `.dmg` for Macs with Apple Silicon.
See [Getting started](docs/getting-started.md) for first-time setup.

## Documentation

The [docs](https://wieluk.github.io/gameyfin-app/docs/) explain every feature in more depth,
especially [save sync](https://wieluk.github.io/gameyfin-app/docs/saves).

## Development

```bash
npm install
npm run dev              # frontend only, with fixture data
npm run fetch-sidecars   # bundled helpers, needed for the Rust tests
npm run tauri dev        # the full app
npm run verify           # typecheck, tests, docs checks and clippy
npm run test:e2e         # the interface in Chromium, on fixture data
npm run package          # installers for this platform, into build/
```

Linux builds need `libudev-dev` plus the WebKit and GTK dev packages. Installers cannot be
cross-built; `.github/workflows/release.yml` builds each platform on its own runner.

## Licence

[MIT](LICENSE). The packages also carry [other software](licenses/README.md).
