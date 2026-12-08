# Preview configurations

Two opt-in overlays for evaluating the row and ribbon work on a nested X
server. They are not installed and never touch the active session.

## Candidate

Release binary built from `engineering/spatial-coherence` with control IPC:

```text
target/preview/maverick-preview
sha256 03627a659fb85316f9992baeaf36829d96e39c21be63809911002536f488a845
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
Open a few terminals inside the nested server (`DISPLAY=:2 alacritty &`) or
start applications from the session.

- **A. Scroll + RIBBON**: `config/preview/ribbon-scroll.toml`
- **B. STILLPOINT + RIBBON**: `config/preview/ribbon-stillpoint.toml`

Both files repeat the compiled keymap because a `[[keybindings]]` table
replaces it. They also enable the experimental row bindings.

## Experimental bindings

| chord | action | note |
|---|---|---|
| `Mod4+Ctrl+h` | shrink column | requested; XKB reports BackSpace |
| `Mod4+Ctrl+l` | grow column | requested; reliable |
| `Mod4+Ctrl+j` | shrink row height | requested; XKB reports Linefeed |
| `Mod4+Ctrl+k` | grow row height | requested; reliable |
| `Mod4+Ctrl+Left/Right` | shrink / grow column | reliable alternative |
| `Mod4+Ctrl+u` | shrink row height | reliable alternative |
| `Mod4+Ctrl+y` | grow row height | reliable alternative |
| `Mod4+Ctrl+Down` | collapse column | displaced default kept reachable |
| `Mod4+Ctrl+e` | equalize rows | |
| `Mod4+Ctrl+w` | reset row height | |
| `Mod4+Ctrl+bracketright/left` | consume tile right / left | |
| `Mod4+Alt+bracketright/left` | expel tile right / left | |

`Mod4+Ctrl+r` remains `reload`; `Mod4+Shift+r` remains `restart`.

## What to evaluate

- Horizontal resize (`grow_col`) and vertical resize (`resize_row`).
- Equalize and reset.
- Navigation (`Mod4+h/j/k/l`, Views `Mod4+1..9`).
- Consume and expel.
- Fullscreen (`Mod4+Shift+f`), floating (`Mod4+Shift+Space`).
- Overview (`Mod4+o`, `Mod4+e`, `Mod4+n`/`Mod4+Shift+o`).
- Restart (`Mod4+Shift+r`) and reload (`Mod4+Ctrl+r`).
- Short-ribbon alignment: with one or two columns, compare
  `ribbon_alignment = "left" | "center" | "right"`; wider ribbons must be
  unaffected.

Human evaluation is not complete until the owner has run the candidate.
