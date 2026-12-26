<p align="center">
  <img src="docs/maverick.svg" width="88" height="88" alt="">
</p>
<h1 align="center">Maverick</h1>
<p align="center">A scrolling window manager for X11, written in Rust.</p>
<p align="center">
  <a href="#installation">Install</a> ·
  <a href="#documentation">Documentation</a> ·
  <a href="README.es.md" lang="es">Español</a>
</p>
<p align="center"><strong>Open more windows without shrinking the ones you already have.</strong></p>

![Maverick Motion. Open a terminal beside Neovim, scroll to Firefox, stack the terminal under the editor and switch windows in Overview.](docs/screenshots/workflow.webp)

<p align="center">
  <a href="CHANGELOG.md"><img alt="Version 2.0.0-rc.9" src="https://img.shields.io/badge/version-2.0.0--rc.9-7FE3CD?labelColor=182B40"></a>
  <a href="https://github.com/Azytar/Maverick/actions/workflows/ci.yml"><img alt="CI on develop" src="https://img.shields.io/github/actions/workflow/status/Azytar/Maverick/ci.yml?branch=develop&amp;label=CI&amp;labelColor=182B40"></a>
  <a href="Cargo.toml"><img alt="Rust 1.85+" src="https://img.shields.io/badge/Rust-1.85%2B-7FE3CD?labelColor=182B40"></a>
  <a href="LICENSE"><img alt="GPL-3.0-only" src="https://img.shields.io/badge/license-GPL--3.0--only-7FE3CD?labelColor=182B40"></a>
</p>
<p align="center">
  <a href="docs/screenshots/workflow.webp">Maverick Motion · 15 s</a> ·
  <a href="docs/screenshots/motion.webp">Full demo · 41 s</a> ·
  <a href="docs/screenshots/ribbon.webp">Columns</a> ·
  <a href="docs/screenshots/weighted-rows.webp">Rows</a> ·
  <a href="docs/screenshots/overview.webp">Overview</a>
</p>

## Features

- **Scrolling tiling** — Keep your editor wide. New columns extend the desktop horizontally.
- **Stillpoint** — Enable this experimental option to keep the camera still while the focused column is fully visible.
- **Live Overview** — Find a window by its contents and jump back into it.
- **Weighted rows** — Stack a terminal below your editor and give the code more room.
- **Simple configuration** — Edit a TOML file and reload it without ending your session.
- **Native X11** — Run a standalone Rust window manager on Linux with your choice of desktop tools.

## Installation

Try the 2.0 release candidate from `develop`. For a stable release, use
[`main`](https://github.com/Azytar/Maverick/tree/main).

You need Linux, X11, Git, Rust 1.85 or newer, Cargo, a C linker and the
[X11 development packages](installer/README.md#build-requirements).

```sh
git clone --branch develop https://github.com/Azytar/Maverick.git
cd Maverick
./installer/install.sh
```

Run the [guided installer](installer/README.md) as your regular user.
It defaults to `~/.local` and offers to keep your existing configuration.
Install Alacritty for the default terminal shortcut or bind your own terminal.

## Getting started

1. Choose **Maverick** at login. If the entry is missing, see
   [`--xsessions-dir`](installer/README.md). For `startx`, end `~/.xinitrc` with `exec maverick`.
2. Press `Super+Return` twice. Use `Super+H` and `Super+L` to switch columns.
3. From the right column, press `Super+Alt+H` to stack both windows.
   Press `Super+Ctrl+K` to give the focused row more space.

## Controls

`Super` is usually the Windows key. Hold it while pressing the other keys.

| Shortcut | Action |
| --- | --- |
| `Super+Return` | Open a terminal |
| `Super+H` / `Super+L` | Focus left / right |
| `Super+J` / `Super+K` | Focus the row below / above |
| `Super+Alt+H` | Move the window into the column on the left |
| `Super+O` | Enter or leave Overview |
| `Super+Shift+C` | Close the focused window |
| `Super+Ctrl+R` | Reload configuration |
| `Super+Shift+Q` | Quit Maverick |

[All shortcuts](docs/controls.md) · [Media keys](config/media-keys.toml)

## Configuration

Edit `maverick/config.toml` under `$XDG_CONFIG_HOME` or, if unset, `~/.config`.
Adjust the existing `[general]` section to try Stillpoint.

```toml
[general]
column_width = 0.5
gaps_inner = 10
gaps_outer = 14
stillpoint = true
```

```sh
maverick --check-config "${XDG_CONFIG_HOME:-$HOME/.config}/maverick/config.toml" && maverick reload
```

A failed reload keeps your previous settings. When adding custom shortcuts,
set `inherit_keybindings = true` under `[general]` to keep the other defaults.

[Sample config](config/config.toml) · [Rules, panels and autostart](docs/configuration.md)

## A working desktop

![Firefox on ArchWiki, Neovim editing Maverick and a Cargo build in Izar, with Rofi open.](docs/screenshots/desktop.webp)

[Recreate this session](docs/session/README.md) with Izar, Rofi and feh.
Applications, wallpaper tools, panels and compositors are installed separately.

## Documentation

- [Layout and Overview](docs/layout.md) · [Focus and game input](docs/x11-input.md)
- [Upgrading from 1.x](docs/migration-2.0.md) · [Installer and removal](installer/README.md)
- [Contributing and tests](CONTRIBUTING.md) · [Architecture](docs/architecture.md) · [Performance](docs/performance.md)

## Status

**[2.0.0-rc.9](CHANGELOG.md) is for testing.** Keep another login session available.
Test login and exit, launching and closing apps, focus, shortcuts, fullscreen,
dialogs, switching workspaces, suspend and monitor changes before daily use.

Maverick supports up to nine workspaces (Views) per monitor. Overview requires
Composite, Render and Damage. Configuration and X11 application compatibility
can still change. Start a fresh session after upgrading the binary.
Include `maverick --build-info` when reporting a bug.

## License

[GPL-3.0-only](LICENSE)
