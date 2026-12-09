# Maverick

Maverick is a spatial tiling window manager for Linux and X11, written in
Rust. A **View** is a horizontal ribbon of columns. Each column holds one
or more windows in weighted rows. The viewport follows focus along the
ribbon, so adding a column can extend the workspace beyond the screen.

**Status:** 2.0.0-rc.1. [Release candidate scope](#status) ·
[Installation](#installation) · [Español](README.es.md)

![Maverick Motion shows spatial navigation, weighted rows and Overview in a 41-second showcase.](docs/screenshots/motion.webp)

[Maverick Motion · 41 s](docs/screenshots/motion.webp) ·
[Ribbon screenshot](docs/screenshots/ribbon.webp) ·
[See Overview](docs/screenshots/overview.webp) ·
[See weighted rows](docs/screenshots/weighted-rows.webp)

The session shown uses external applications and a configured wallpaper,
gaps and focus border. The installer provides the WM, a sample configuration
and an X11 session entry. A compositor, panel, launcher and notifications
are separate components.

- [Features](#features)
- [Installation](#installation)
- [Getting started](#getting-started)
- [Controls](#controls)
- [Configuration](#configuration)
- [Documentation](#documentation)
- [Development](#development)
- [License](#license)

## Features

- **Logical Views.** A View is a container of windows, not an X11 window.
  Creating, selecting or removing one is a pure state transition. Views have
  stable, never-reused identities, so a stale reference is detectable instead
  of silently pointing at another View. A monitor holds up to nine.
- **Scroll layout with weighted rows.** Columns have widths expressed as a
  fraction of the monitor workarea, and rows inside a column have weights.
  Adding a column extends the ribbon instead of shrinking its neighbours.
- **STILLPOINT camera.** Opt-in (`stillpoint = true`): when the focused column
  is already visible the camera stays exactly where it is; otherwise it moves
  only enough to bring the column into view. The default policy centers the
  focused column.
- **Overview** (`Super+O`) is a fixed-scale navigation viewport: reduced live
  images of the existing windows, panned by the camera, with no client resizes,
  maps or unmaps. It needs Composite, Render and Damage; if they are missing,
  entry is refused rather than faked by resizing applications.
- **Floating clients** keep their own screen-space geometry. Transients,
  dialogs, rules and `Super+Shift+Space` put a window outside the layout.
- **X11 and EWMH.** One authoritative Xlib display whose event queue is owned
  by XCB, RandR monitor discovery, dock struts, `_NET_WM_STATE`, client lists and
  focus/restart handoff. There is no Wayland backend.
- **Minimal by default.** The default build has no control server. The
  `control-ipc` feature enables it; `maverickctl` is an independent client that
  never links the window manager or opens an X display.

Maverick is a window manager, not a desktop environment. Compositing, panels,
launchers, notifications and wallpapers are other programs; Maverick starts
them only when they are listed in `[autostart]` and reads the struts they
publish.

## Installation

Requirements: Linux, an X11 server, a C linker, Rust 1.85 or newer, and the
X11 development headers (`libX11` and `libX11-xcb`).

```bash
# Arch Linux
sudo pacman -S --needed base-devel rust libx11 libxcb
# Debian / Ubuntu
sudo apt install --no-install-recommends build-essential cargo \
  libx11-dev libx11-xcb-dev libxcb1-dev
# Fedora
sudo dnf install -y cargo gcc libX11-devel libxcb-devel
```

For a `startx` session, `xorg-server` and `xorg-xinit` are also required.

### Install the release candidate

Use `develop` to evaluate the current release candidate. `main` is the
stable channel. Run the guided installer from the source checkout as your
regular user:

```bash
git clone --branch develop https://github.com/Azytar/Maverick.git
cd Maverick
./installer/install.sh --minimal
```

**Minimal** (the default for new installs) builds and installs `maverick`
without control IPC. To enable the control socket and install the pinned,
independently built `maverickctl` client, choose **With Control** instead:

```bash
./installer/install.sh --with-control
```

The installer checks build prerequisites, including Cargo and X11 linkage,
then builds from source. It uses `$HOME/.local` by default with ordinary user
permissions. You can keep existing configuration and choose whether to add
the install directory to `PATH`. The interface supports English and Spanish
(`--lang en|es|auto`).

Both modes install `share/xsessions/maverick.desktop` under the chosen prefix.
Use `--xsessions-dir DIR` if your display manager reads another directory
you can write to. The installer verifies the build profile, runs the installed
`maverick --version`, and checks the client's help commands in With Control mode.

See the [installer guide](installer/README.md) for the complete options,
file locations and uninstall instructions.

## Getting started

For `startx`, end `~/.xinitrc` with:

```sh
exec maverick
```

To select Maverick in a display manager, place maverick.desktop in a directory that your manager reads. See the installer's `--xsessions-dir DIR` option in [installer/README.md](installer/README.md). Verify the install from a test X11 session:

```bash
maverick --version
maverick --check-config "${XDG_CONFIG_HOME:-$HOME/.config}/maverick/config.toml"
# To start the session, use exec maverick in .xinitrc.
```

In a test session, `--replace` asks to take over from the active WM. Use
`--debug` or `--log-level <level>` for logging and `--build-profile` to print
`minimal` or `control`. Restarting preserves the live layout, column widths,
floating geometry, fullscreen restore state and camera.

Keep a way back to another session while Maverick is in preview.

## Controls

`Super` is Mod4, normally the Windows key. The compiled defaults:

| action | binding |
| --- | --- |
| Terminal (`alacritty`) | `Super+Return` |
| Launcher: run command / desktop entry (`rofi`) | `Super+Shift+P` / `Super+P` |
| Close focused window | `Super+Shift+C` |
| Toggle floating | `Super+Shift+Space` |
| Toggle fullscreen / maximize | `Super+Shift+F` / `Super+Shift+M` |
| Restore layout | `Super+Shift+Escape` |
| Focus left / down / up / right | `Super+H` / `J` / `K` / `L` |
| Move window left / down / up / right | `Super+Shift+H` / `J` / `K` / `L` |
| New column | `Super+Shift+Return` |
| Shrink / grow column | `Super+Ctrl+H` / `L` |
| Shrink / grow row height | `Super+Ctrl+J` / `K` |
| Collapse column | `Super+Ctrl+C` |
| Reset row height / equalize rows | `Super+Ctrl+W` / `E` |
| Consume tile left / right | `Super+Alt+H` / `L` |
| Expel tile left / right | `Super+Alt+Shift+H` / `L` |
| Recenter focused column | `Super+T` |
| Quit / restart | `Super+Shift+Q` / `Super+Shift+R` |
| Overview toggle / enter / next / previous | `Super+O` / `Super+E` / `Super+N` / `Super+Shift+O` |
| Page-snap right / left | `Super+]` / `[` |
| Select View / send window to View | `Super+1..9` / `Super+Shift+1..9` |

`Super+J` / `K` cycle rows inside the focused column; `Super+Ctrl+J` / `K`
resize the focused row. Horizontal movement across a single-window column swaps
the columns. Consume merges a tile into the neighbour, expel extracts it into its
own column; neither rewrites a surviving column's width. Bindings resolve
through the active XKB layout.

`view_next`, `view_prev`, `view_create` and `view_remove` have no default
bindings. Add them to `[[keybindings]]` or dispatch the corresponding action
with `maverickctl msg` in a control build. `maverickctl msg view NUM` selects
an existing View by its 1-based position.

## Configuration

Configuration is optional. Maverick reads
`$XDG_CONFIG_HOME/maverick/config.toml`, falling back to
`~/.config/maverick/config.toml`, and uses compiled defaults for anything the
file does not set.

```toml
[general]
column_width = 0.5
gaps_inner = 10
gaps_outer = 14
focus_mouse = false
stillpoint = true
```

Key defaults: `view_count = 9` (max 9), `column_width = 0.6`, `gaps_inner = 4`,
`gaps_outer = 8`, `border_width = 0`, `focus_mouse = false`,
`overview_scale = 0.76`, `overview_min_scale = 0.25`, `stillpoint = false`.
`overview_zoom_min` remains an alias of `overview_min_scale`, and `border_w` of
`border_width`.

Malformed TOML falls back to compiled defaults; an invalid entry is diagnosed
and ignored while the rest loads. `[[keybindings]]` and `[[rules]]` replace the
compiled lists outright when declared. Validate with `maverick --check-config`.

The commented sample in [config/config.toml](config/config.toml) covers the
wider vocabulary without enabling it. See
[docs/configuration.md](docs/configuration.md) for merge semantics, rules,
autostart and optional file-chooser portals, and
[docs/migration-2.0.md](docs/migration-2.0.md) when coming from 1.x.

## Documentation

- [docs/architecture.md](docs/architecture.md) — module boundaries and invariants.
- [docs/layout.md](docs/layout.md) — Views, Scroll, STILLPOINT, Overview and floating clients.
- [docs/configuration.md](docs/configuration.md) — configuration semantics.
- [docs/migration-2.0.md](docs/migration-2.0.md) — migrating from Maverick 1.x.
- [docs/control-operations.md](docs/control-operations.md) — the control protocol (`control-ipc`).
- [docs/sessions.md](docs/sessions.md) — nested sessions and their security boundary.
- [docs/x11-input.md](docs/x11-input.md) — focus and game input.
- [docs/performance.md](docs/performance.md) — how to measure the WM.
- [docs/testing/native-suite.md](docs/testing/native-suite.md) and
  [docs/testing/legacy-inventory.md](docs/testing/legacy-inventory.md) — the test suites.

`maverickctl` (control builds) speaks to a running instance over its private
Unix socket: `maverickctl list`, `state`, `query tree`, `msg view 3`,
`subscribe`, `reload`, `restart`, `quit`. Instance selection prefers `--session`,
then `--name`, then `$MAVERICK_INSTANCE`, then the sole instance on the display.
`maverickctl session` manages whole nested graphical sessions; see
[docs/sessions.md](docs/sessions.md).

## Development

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets --all-features --locked
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
cargo test -p maverick --all-targets --no-default-features --locked
cargo test -p maverick --features control-ipc --all-targets --locked
cargo doc --workspace --no-deps
cargo xtask test all
```

Layout, ViewNavigator and command work is covered by pure state tests that need
no display. Protocol, stacking and focus behaviour use an isolated X server
through `maverick-testkit`. Real-X11 probes and manual harnesses live in
`tests/`; read each one before running it. The installer has its own suite
(`installer/lint.sh`, `python3 installer/tests/partition.py`).

CI covers MSRV 1.85, the workspace with strict Clippy and both feature sets, the
installer, and isolated X11 campaigns. See [CONTRIBUTING.md](CONTRIBUTING.md)
and [AGENTS.md](AGENTS.md).

## Status

Maverick 2.0 is a release candidate (`2.0.0-rc.1`), not a declared stable
release. Scope is Linux and X11 only. There is one layout (Scroll), at most nine
Views per monitor, and no tenth digit binding. ICCCM/EWMH coverage is what the
window manager needs, not a claim of complete protocol or application coverage.
Monitor cycling follows enumeration order, not physical direction. The in-tree
TOML parser supports a subset of TOML. Configuration, internal APIs and
presentation policy can still change.

Before relying on it for important work, validate a disposable session on the
target machine: login and exit, application launch and close, focus and input,
fullscreen, floating and transient dialogs, View switching, suspend/resume and
monitor changes.

## License

GPL-3.0-only. See [LICENSE](LICENSE).
