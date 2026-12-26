# The Maverick desktop

[Español](README.es.md) · [Screenshot](../screenshots/desktop.webp) · [15-second loop](../screenshots/workflow.webp)

The capture uses Maverick under X11 at 2560 × 1440, Firefox with
[ArchWiki](https://wiki.archlinux.org/title/Window_manager), Neovim,
[Izar](https://github.com/Azytar/Izar), Rofi and feh. The loop uses the
same desktop at 1920 × 1080. The build is sped up. The shortcut labels
and the stronger focus outline in Overview are annotations.

## Try the session

Install the programs separately, along with DejaVu Sans and DejaVu Sans Mono.
Izar needs Vulkan 1.3. Run the commands below from the Maverick checkout.
The font sizes and gaps are tuned for the capture resolution.

1. Check [maverick.toml](maverick.toml) with
   `maverick --check-config docs/session/maverick.toml`. In a fresh X11
   session, start `maverick --config docs/session/maverick.toml`.
   This example binds `Super+Return` to Izar and keeps the other defaults.
2. Set the [wallpaper](fjord.svg) with `feh --no-fehbg --bg-fill docs/session/fjord.svg`.
   If your build of feh lacks SVG support, export the SVG as a PNG first.
3. Open Firefox on the ArchWiki page, then launch
   `izar --config-file docs/session/izar.toml`. In Izar, run
   `nvim -u docs/session/init.vim +988 maverick-core/src/layout.rs`.
4. Launch a second Izar with the same [theme](izar.toml) and run `cargo build`.
   Press `Super+Alt+H` to stack it below Neovim, then `Super+Ctrl+J` twice
   to give the editor more space.
5. Open the launcher with `rofi -show drun -display-drun Run -theme docs/session/fjord.rasi`.
   Its entries depend on the installed applications.

For the same colors from `Super+Return`, merge the theme into your Izar
configuration at `~/.config/izar/config.toml`. The [Neovim settings](init.vim)
and [Rofi theme](fjord.rasi) apply only to the commands above.

The ArchWiki article visible in the screenshot and loop is by
[ArchWiki contributors](https://wiki.archlinux.org/title/Window_manager?action=history)
and is available under the [GNU Free Documentation License 1.3 or later](https://www.gnu.org/licenses/fdl-1.3.html).
