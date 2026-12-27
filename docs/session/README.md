# Fjord desktop

[Español](README.es.md) · [Maverick Motion · 15 s](../screenshots/workflow.webp) · [Launcher](../screenshots/launcher.webp)

![Polybar above Firefox and Neovim, with the build in Izar below the editor.](../screenshots/desktop.webp)

Click **Maverick** to open Rofi. The four numbers in Polybar switch workspaces.
The center label follows keyboard focus, including in Overview.

## Set up the session

Install [Izar](https://github.com/Azytar/Izar), Rofi, Polybar, feh, Firefox,
Neovim and the DejaVu Sans and DejaVu Sans Mono fonts separately. Izar requires Vulkan
1.3. The examples use Rofi 1.7.5 with Breeze icons, Polybar 3.7.2 and a
2560 × 1440 display. Rofi lists the applications installed on your system.

Run these commands from the Maverick checkout. The copy commands ask before
replacing an existing file. If you already have an Izar configuration, merge
the [color and font settings](izar.toml) you want instead.

```sh
config="${XDG_CONFIG_HOME:-$HOME/.config}"
mkdir -p "$config/rofi/themes" "$config/izar"
cp -i docs/session/fjord.rasi "$config/rofi/themes/"
cp -i docs/session/izar.toml "$config/izar/config.toml"
maverick --check-config docs/session/maverick.toml
```

If Izar is missing from Rofi, check that `izar` is on your session's `PATH`
and install the [desktop entry](izar.desktop).

```sh
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$apps"
cp -i docs/session/izar.desktop "$apps/"
```

For a new X11 session, adjust the checkout path and end your
`~/.xinitrc` with these lines. Keep a way to return to your usual desktop.

```sh
cd "$HOME/Maverick" || exit 1
feh --no-fehbg --bg-fill docs/session/fjord.svg
polybar -c docs/session/polybar.ini fjord &
exec maverick --config docs/session/maverick.toml
```

If feh lacks SVG support, export the [wallpaper](fjord.svg) to PNG and
change the path. The [panel](polybar.ini) reserves space with
`override-redirect = false`. On smaller screens, reduce its height and font
sizes. The [Rofi theme](fjord.rasi) adjusts to the display width.

## Follow the demo

1. Open [ArchWiki](https://wiki.archlinux.org/title/Window_manager) in Firefox.
   Press `Super+Return` to open Izar. From the repository root, run
   `nvim -u docs/session/init.vim +/stillpoint_scroll maverick-core/src/layout.rs`.
2. Press `Super+P`, type `iza` and press Return. In the new terminal, run
   `cargo build` from the checkout. The demo reuses a previous build.
3. Use `Super+H` and `Super+L` to move between columns. From the terminal,
   press `Super+Alt+H` to stack it below Neovim. Repeat `Super+Ctrl+J`
   to shrink the terminal.
4. Press `Super+O`, navigate with `Super+H/J/K/L`, then press `Super+O` again.
   The key labels and extra focus outline in the video are annotations.

[Session shortcuts](maverick.toml) · [Neovim theme](init.vim) ·
[Columns](../screenshots/ribbon.webp) · [Rows](../screenshots/weighted-rows.webp) · [Overview](../screenshots/overview.webp)

The article shown is by [ArchWiki contributors](https://wiki.archlinux.org/title/Window_manager?action=history)
under the [GNU Free Documentation License 1.3 or later](https://www.gnu.org/licenses/fdl-1.3.html).
