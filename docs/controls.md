# Keyboard shortcuts

[Maverick](../README.md) · [Español](controls.es.md)

`Super` is Mod4, normally the Windows key. The table lists the default shortcuts.

| action | binding |
| --- | --- |
| Terminal (`alacritty`) | `Super+Return` |
| Launcher for a command / desktop entry (`rofi`) | `Super+Shift+P` / `Super+P` |
| Close focused window | `Super+Shift+C` |
| Toggle floating | `Super+Shift+Space` |
| Switch focus between tiles and floats | `Super+Space` |
| Hide or show floats on this View | `Super+Ctrl+Space` |
| Next / previous float | `Super+Ctrl+Tab` / `Super+Ctrl+Shift+Tab` |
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
| Reload configuration | `Super+Ctrl+R` |
| Restart | `Super+Shift+R` or `Super+F5` |
| Quit | `Super+Shift+Q` |
| Focus next monitor / send window to it | `Super+Tab` / `Super+Shift+Tab` |
| Overview toggle / focus selected column and exit / next / previous | `Super+O` / `Super+E` / `Super+N` / `Super+Shift+O` |
| Page-snap right / left | `Super+]` / `[` |
| Select View / send window to View | `Super+1..9` / `Super+Shift+1..9` |

`Super+J` / `K` cycle rows inside the focused column. `Super+Ctrl+J` / `K`
resize the focused row. Horizontal movement across a single-window column swaps
the columns. Consume merges a tile into the neighbour. Expel moves it to a new
column. Both preserve the widths of the remaining columns. Bindings resolve
through the active XKB layout.

`view_next`, `view_prev`, `view_create` and `view_remove` have no default
bindings. Add them to `[[keybindings]]`. To select an existing View by
position, use an action such as `view:3`. Positions start at 1.

## Floating windows

Use `Super+Shift+Space` to float the focused window or return it to the tiles.
Press `Super+Space` to recall the last float, even over a fullscreen game.
Press it again to return focus to the game.

When several floats overlap in Overview, cycle through them with
`Super+Ctrl+Tab`. Press `Super+O` to leave with the selected window focused.
Use `Super+Ctrl+Space` to hide independent floats on this View. Dialogs of
visible tiles stay available. Restored floats keep their positions.

For a custom keymap, copy the missing shortcuts from
[config/floating.toml](../config/floating.toml). See the
[floating layer settings](configuration.md#floating-layer) for fullscreen policies.
