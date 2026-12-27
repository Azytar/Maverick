<h1 align="center">
  <img src="docs/maverick.svg" width="36" height="36" align="absmiddle" alt=""> Maverick
</h1>
<p align="center">A scrolling window manager for X11, written in Rust.<br>
  <strong>Open more windows without shrinking the ones you already have.</strong></p>
<p align="center">
  <a href="#installation">Install</a> ·
  <a href="#configuration">Configure</a> ·
  <a href="docs/session/README.md">Desktop</a> ·
  <a href="#documentation">Docs</a> ·
  <a href="README.es.md" lang="es">Español</a>
</p>

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/screenshots/desktop.webp">
  <img src="docs/screenshots/workflow.webp" alt="Maverick Motion. Rofi opens Izar beside Neovim. The terminal moves below the editor, then Overview switches focus between windows.">
</picture>

<p align="center">
  <a href="CHANGELOG.md"><img height="18" alt="Version 2.0.0-rc.11" src="https://img.shields.io/badge/v2.0.0--rc.11-92D5C9"></a>
  <a href="https://github.com/Azytar/Maverick/actions/workflows/ci.yml"><img height="18" alt="CI on develop" src="https://img.shields.io/github/actions/workflow/status/Azytar/Maverick/ci.yml?branch=develop&amp;label=CI&amp;labelColor=203A42"></a>
  <a href="Cargo.toml"><img height="18" alt="Rust 1.85+" src="https://img.shields.io/badge/Rust-1.85%2B-92D5C9?labelColor=203A42"></a>
  <a href="LICENSE"><img height="18" alt="GPL-3.0-only" src="https://img.shields.io/badge/GPL--3.0--only-92D5C9"></a>
</p>
<p align="center">
  <a href="docs/screenshots/workflow.webp">Loop (15 s)</a> ·
  <a href="docs/screenshots/motion.webp">Full demo (41 s)</a> ·
  <a href="docs/screenshots/desktop.webp">Still (1440p)</a>
</p>

## Features

- **Scrolling tiling** — Open a terminal beside your editor and scroll back to the browser.
- **Stillpoint** — Keep the camera still while the focused column is fully visible. This option is experimental.
- **Live Overview** — See live previews, select a window and return to it at full size.
- **Weighted rows** — Stack your terminal below the editor and adjust their heights.
- **Simple configuration** — Reload your TOML settings without closing applications.
- **Native X11** — Choose your own panel, launcher and compositor on Linux.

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

If a floating window covers your editor, press `Super+Ctrl+Space` to hide
floats on this workspace. Press it again to restore them, even in Overview.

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

## Fjord desktop

[![Rofi with Izar selected on the second workspace. Polybar shows all four workspaces above the fjord.](docs/screenshots/launcher.webp)](docs/session/README.md)

Click **Maverick** in Polybar or press `Super+P` to launch an application with Rofi.
The [session guide](docs/session/README.md) includes the wallpaper, themes and
shortcuts. These desktop tools are separate from the window manager.

## Documentation

- [Layout and Overview](docs/layout.md) · [Focus and game input](docs/x11-input.md)
- [Upgrading from 1.x](docs/migration-2.0.md) · [Installer and removal](installer/README.md)
- [Contributing and tests](CONTRIBUTING.md) · [Architecture](docs/architecture.md) · [Performance](docs/performance.md)

## Status

**[2.0.0-rc.11](CHANGELOG.md) is for testing.** Keep another login session available.
Test login and exit, launching and closing apps, focus, shortcuts, fullscreen,
dialogs, switching workspaces, suspend and monitor changes before daily use.

Maverick supports up to nine workspaces (Views) per monitor. Overview requires
Composite, Render and Damage. Configuration and X11 application compatibility
can still change. Start a fresh session after upgrading the binary.
Include `maverick --build-info` when [reporting a bug](https://github.com/Azytar/Maverick/issues).

## License

[GPL-3.0-only](LICENSE)
