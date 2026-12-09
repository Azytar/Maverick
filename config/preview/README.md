# Preview configurations

Two opt-in overlays for evaluating the camera policies on a nested X server.
They are not installed and never touch the active session. Both inherit the
compiled default keymap; neither declares a `[[keybindings]]` table, so they
cannot drift from the shipped defaults.

## Candidate

Release binary built from `engineering/spatial-coherence` with control IPC:

```text
target/preview/maverick-preview
sha256 58629b34e36b2080017a6be40cea6bca3fcc45351f4f84e0adc7f31c4568becc
profile: control
```

Rebuild it with:

```sh
cargo build --release --features control-ipc --locked
mkdir -p target/preview
cp target/release/maverick target/preview/maverick-preview
sha256sum target/preview/maverick-preview
```

## Launch inside Xephyr

```sh
Xephyr -br -ac -noreset -screen 1600x900 :2 &
DISPLAY=:2 ./target/preview/maverick-preview \
    --config config/preview/ribbon-scroll.toml
```

Use `:3`, `:4`, … if `:2` is taken (`xdpyinfo -display :2` must fail first).
Open a few terminals inside the nested server (`DISPLAY=:2 alacritty &`).

- **A. Scroll + RIBBON**: `config/preview/ribbon-scroll.toml`
- **B. STILLPOINT + RIBBON**: `config/preview/ribbon-stillpoint.toml`

The files differ only in `stillpoint`, so any camera difference is
attributable to that policy. Both set `ribbon_alignment = "center"`; edit it to
`"left"` or `"right"` to compare short-ribbon placement.

## Default bindings

| binding | action |
|---|---|
| `Mod4+H/J/K/L` | focus left / down / up / right |
| `Mod4+Shift+H/J/K/L` | move window left / down / up / right |
| `Mod4+Ctrl+H` / `Mod4+Ctrl+L` | shrink / grow column width |
| `Mod4+Ctrl+J` / `Mod4+Ctrl+K` | shrink / grow row height |
| `Mod4+Ctrl+C` | collapse column |
| `Mod4+Ctrl+W` | reset row height |
| `Mod4+Ctrl+E` | equalize rows |
| `Mod4+Alt+H` / `L` | consume tile left / right (alias `Mod4+Ctrl+[` / `]`) |
| `Mod4+Alt+Shift+H` / `L` | expel tile left / right (alias `Mod4+Alt+[` / `]`) |
| `Mod4+Shift+Return` | new column |
| `Mod4+O` / `Mod4+E` | toggle Overview / enter Overview |
| `Mod4+=` / `Mod4+-` | viewport zoom in / out |
| `Mod4+]` / `Mod4+[` | page-snap right / left |
| `Mod4+Shift+R` | restart |

The complete compiled map is in the main README.

## What to evaluate

- Horizontal resize (`Mod4+Ctrl+H/L`) and vertical resize (`Mod4+Ctrl+J/K`).
- Equalize and reset.
- Navigation (`Mod4+H/J/K/L`, Views `Mod4+1..9`).
- Consume and expel.
- Fullscreen (`Mod4+Shift+F`), floating (`Mod4+Shift+Space`).
- Overview (`Mod4+O`, `Mod4+E`, `Mod4+N` / `Mod4+Shift+O`).
- Restart (`Mod4+Shift+R`) and reload (`Mod4+Ctrl+R`).
- Short-ribbon alignment with one or two columns: `left`, `center`, `right`;
  wider ribbons must be unaffected.

Human evaluation is not complete until the owner has run the candidate.
