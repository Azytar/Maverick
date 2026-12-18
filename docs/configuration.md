# Configuration

Maverick reads `$XDG_CONFIG_HOME/maverick/config.toml`, falling back to
`~/.config/maverick/config.toml`, and uses compiled defaults for anything the
file does not set. Configuration is optional.

```toml
[general]
column_width = 0.5
gaps_inner = 10
gaps_outer = 14
focus_mouse = false
```

Validate a file without starting a window manager:

```bash
maverick --check-config ~/.config/maverick/config.toml
```

Exit status is `0` when clean and `1` on warnings or errors. The check opens no
display.

In an active X11 session, `maverick reload` rereads the file used at startup,
including a path passed to `--config`. Use `maverick restart` to re-execute
the manager with the same arguments and restore the live layout.

## `[general]`

| key | default | meaning |
| --- | --- | --- |
| `view_count` | `9` | Views per monitor at startup (1–9) |
| `column_width` | `0.6` | column width as a fraction of the monitor workarea; between `0.1` and `1.0` |
| `gaps_inner` | `4` | gap between adjacent tiles |
| `gaps_outer` | `8` | gap between tiles and the screen edge |
| `border_width` | `0` | tile border width in pixels; zero disables borders |
| `focus_mouse` | `false` | whether moving the pointer changes focus |
| `honor_initial_state` | `false` | honour a client's map-time maximized/fullscreen state instead of normalising it |
| `auto_view_binds` | `true` | generate the `Super+<digit>` View bindings |
| `smart_gaps` | `false` | suppress outer gaps where only one tile is visible |
| `corner_radius` | `0` | tile corner radius in pixels |
| `view_names` | `["1"]` … `["9"]` | View labels published as `_NET_DESKTOP_NAMES` |
| `overview_scale` | `0.76` | the scale Overview is entered at |
| `overview_min_scale` | `0.25` | floor for the Overview entry scale |
| `stillpoint` | `false` | keep the camera when the focused column is already visible |
| `ribbon_alignment` | `"center"` | place a short ribbon at `left`, `center` or `right`; ignored while it is wider |

Use `gaps` to set both inner and outer spacing at once. `warp_cursor` defaults to `false`.

Aliases include `n_tags` for `view_count`, `tag_names` for `view_names` and
`auto_workspace_binds` for `auto_view_binds`. `border_w` is an alias for
`border_width`, and `overview_zoom_min` for
`overview_min_scale`. Both scale keys take a value between `0.05` and `1.0`; an
out-of-range value is ignored with a diagnostic, as is a floor above the target
(the floor normalizes to the target). When both floor keys appear,
`overview_min_scale` wins and a disagreement is diagnosed.
`overview_scale = 1.0` with `overview_min_scale = 1.0` asks for a full-size
Overview with no reduction.

Maverick ignores `default_col_width`, `default_col_w` and `split_bias` and
reports a diagnostic. Set `column_width` to a fraction of the workarea.

`[colors]` accepts `normal`, `focused` and `urgent`, also readable as
`col_normal`, `col_focused` and `col_urgent`. They affect window borders only.
The old `[general].theme` setting is ignored. Set individual colors in `[colors]`.
With `border_width = 0` none of them is visible.

## Merge semantics

- Ordinary settings are merged field by field.
- `[[keybindings]]` and `[[rules]]` **replace** the compiled list outright when
  declared. The compiled rule list is empty. To customize bindings while
  keeping the other defaults, uncomment the complete keybinding section of the
  sample before editing it. Automatic numeric View bindings still fill
  unclaimed slots.

## Malformed or partial files

- Malformed TOML uses compiled defaults on startup. A failed reload keeps the active configuration.
- An invalid individual entry is diagnosed and ignored; the rest of the file
  still loads.
- Unknown tables are skipped. A likely misspelling can produce a suggestion.
- An unknown key inside a known table is reported as a warning and ignored.

## Application rules

`class`, `instance` and `title` match case-insensitive substrings of the
window's own strings; `window_type` (alias `type`) matches one complete
normalised `_NET_WM_WINDOW_TYPE` name. Every criterion present in a rule must
match.

```toml
[[rules]]
class = "calculator"
float = true
size = [480, 360]
position = [120, 100]
```

| rule key | aliases | effect |
| --- | --- | --- |
| `class`, `instance`, `title` | — | case-insensitive substring match |
| `window_type` | `type` | one complete normalised `_NET_WM_WINDOW_TYPE` name |
| `float` | — | manage the window as a floating client |
| `sticky` | — | show the window on every View of its monitor |
| `view` | `workspace`, `ws` | place the window on this 1-based View |
| `size` | — | `[width, height]` for a floating window |
| `position` | — | `[x, y]` relative to the workarea origin |
| `opacity` | — | window opacity |
| `border_width` | `border_w` | per-window border width |
| `honor_initial_state` | — | opt this window out of initial-state normalisation |
| `ignore_initial_state` | `no_initial_state`, `no_maximize` | the inverse |
| `deny_fullscreen` | `no_fullscreen` | refuse the client's own fullscreen requests (not the `Super+Shift+F` binding) |
| `true_fullscreen` | `exclusive_fullscreen` | ask for a real exclusive overlay; takes precedence over `deny_fullscreen` |

## Autostart

`[autostart] commands` is a list of argument lists:

```toml
[autostart]
commands = [["polybar", "main"], ["picom", "--vsync"]]
```

A list replaces the compiled one. The default is empty. Maverick runs each
entry once on a fresh launch, after it has published the X11 desktop.
`maverick reload` and `maverick restart` leave those processes alone, even
if the saved window layout cannot be restored. Edits to the list take effect
on the next fresh launch. A separate `maverick --replace` is a fresh launch.

Maverick does not monitor or respawn these programs. Docks that publish
struts reserve workarea automatically.

An empty `[autostart].commands = []` (also `apps` / `programs` aliases) is a
valid way to disable the compiled autostart list.

## Optional file chooser portals

For applications that use a portal file chooser, install `xdg-desktop-portal`
and `xdg-desktop-portal-gtk` from your distribution. Neither is a Maverick
dependency, and both must use the same session D-Bus as the application. Reuse
the bus of your login session; for a minimal `startx` session without one, the
launcher can use `exec dbus-run-session -- maverick`.

Select the GTK backend in `~/.config/xdg-desktop-portal/portals.conf`:

```ini
[preferred]
default=gtk
```

Packages normally provide D-Bus activation. To start the services explicitly,
uncomment only the two portal entries in the sample's existing
`[autostart].commands` array. The sample uses Arch Linux's `/usr/lib` paths;
Debian/Ubuntu normally use `/usr/libexec`. Check the paths your packages
installed before enabling them, and start each service once.

Services started by Maverick inherit its X11 environment. For services
activated by an existing D-Bus session, publish the session environment from
its launcher first:

```bash
dbus-update-activation-environment DISPLAY XAUTHORITY XDG_CURRENT_DESKTOP
```

Check that the frontend exposes a file chooser backend:

```bash
dbus-send --session --print-reply --dest=org.freedesktop.portal.Desktop \
  /org/freedesktop/portal/desktop org.freedesktop.DBus.Properties.Get \
  string:org.freedesktop.portal.FileChooser string:version
```

A successful reply contains a version number. Removing the portal entries from
autostart does not disable services activated independently by the session.

## Retired keys

`accordion_boost` is still recognized but ignored with a diagnostic, as are the
retired layout and ViewReturn actions. See
[migration-2.0.md](migration-2.0.md).
