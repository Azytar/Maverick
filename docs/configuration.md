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
the running binary with the same arguments and restore the live layout.
This requires Linux procfs. A package upgrade takes effect on the next fresh
start. If `exec` returns an error, the existing WM keeps its X connection
and reconciles `managed` against the current config. The request command
only confirms delivery to X11. Check the WM log for the final outcome.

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
| `inherit_keybindings` | `false` | keep compiled shortcuts on chords the user did not bind |
| `auto_view_binds` | `true` | generate the `Super+<digit>` View bindings |
| `smart_gaps` | `false` | suppress outer gaps where only one tile is visible |
| `corner_radius` | `0` | tile corner radius in pixels |
| `view_names` | `["1"]` … `["9"]` | View labels published as `_NET_DESKTOP_NAMES` |
| `overview_scale` | `0.76` | the scale Overview is entered at |
| `overview_min_scale` | `0.25` | floor for the Overview entry scale |
| `stillpoint` | `false` | keep the camera when the focused column is already visible |
| `ribbon_alignment` | `"center"` | place a short ribbon at `left`, `center` or `right`; ignored while it is wider |

Use `gaps` to set both inner and outer spacing at once. `warp_cursor` defaults to `false`.

Changing `view_count` on reload resizes each monitor's list. For example,
going from three Views to one appends the columns and floats of Views 2
and 3 to View 1. Growing back creates empty Views. A reload with the same
configured count preserves Views created or removed during the session.
See [View identity](layout.md#views-and-view-identity).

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
- With no `[[keybindings]]`, the compiled shortcuts stay active. The first
  user row replaces that list unless `[general]` sets `inherit_keybindings = true`.
  In that case each valid row overrides only its own combination. Duplicate
  user combinations keep the first valid row and produce a diagnostic.
- `auto_view_binds` independently fills free numeric View shortcuts last.
- `[[rules]]` replaces the rule list, which is empty by default.

## Laptop and media keys

Maverick leaves these keys free by default. Open `xev -event keyboard`,
focus its window and press the key **before** setting up the shortcut.
Use the name next to `keysym` or its hexadecimal value. A key labelled F5
might emit `F5`, a brightness symbol, or no X key event. If nothing appears,
check existing grabs and firmware behaviour first. Do not add a second
handler if the device or another service already acts on the press.

Add the setting to the existing `[general]` table and append each chosen
row at the end of your file. If you already maintain a complete custom
keymap, leave inheritance off.

```toml
[general]
inherit_keybindings = true

[[keybindings]]
key = "XF86AudioRaiseVolume"
action = "spawn:wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 5%+"
repeat_interval_ms = 100

[[keybindings]]
key = "XF86AudioMute"
action = "spawn:wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle"
repeat = false
```

| Per-binding option | Behaviour |
| --- | --- |
| Both omitted | `toggle_float`, `focus_layer` and `toggle_float_visibility` fire once per press. Spawns wait 200 ms, other discrete actions 60 ms and continuous actions have no added delay. |
| `repeat = false` | Fire once until release, even on a long hold. |
| `repeat = true` | Accept server repeats at most once every 100 ms while held. |
| `repeat_interval_ms = 150` | Enable repeats with a 150 ms minimum. Values from 20 to 60000 are valid. An explicit `repeat = true` is optional. |

An invalid policy, including `repeat = false` with an interval, discards
that row with a diagnostic. For explicit policies the first press fires
immediately and a real release re-arms it. The interval filters X11 events.
It cannot make a non-repeating keyboard send more events. Each accepted
`spawn:` runs a command, so choose a sensible step size and interval.

[media-keys.toml](../config/media-keys.toml) is an optional example. Its
commands require the corresponding tools and device permissions. To raise
volume with PulseAudio use `spawn:pactl set-sink-volume @DEFAULT_SINK@ +5%`,
or for ALSA use `spawn:amixer -q sset Master 5%+` if your mixer has a Master
control. Use only one backend for a given shortcut.

Names are case insensitive. `AudioMicMute` and `XF86AudioMicMute` mean
the same symbol. Other examples include `XF86KbdBrightnessUp`,
`XF86KbdBrightnessDown`, `XF86KbdLightOnOff`, `XF86TouchpadToggle`,
`XF86WLAN`, `XF86Bluetooth` and `XF86RFKill`. For an airplane switch,
bind a command that implements your own radio policy. Toggling Wi-Fi
alone leaves other radios unchanged. No radio command is enabled in the example.

Check with `maverick --check-config`, then use `maverick reload`. The check
validates the file offline. It cannot verify installed tools, hardware or
whether someone else has already grabbed the key.

## Floating layer

A common use is to check a terminal over a fullscreen application. Turn the
terminal into a float with `Super+Shift+Space`, enter fullscreen in another
window, then press `Super+Space` to bring the terminal forward. Press it again
to return. The fullscreen client keeps its geometry and fullscreen state.

Maverick 2.0 includes the [following shortcuts](../config/floating.toml) by default.
If you maintain a complete custom keymap, copy just the missing bindings.
To inherit all unclaimed shortcuts, set `inherit_keybindings = true` in your
existing `[general]` table. Your explicit bindings take precedence.
`Super+Tab` and `Super+Shift+Tab` still control monitors.

```toml
[floating]
above_tiles = true
fullscreen = "on_demand"
remember_focus = true

[[keybindings]]
key = "Mod4+space"
action = "focus_layer"
repeat = false

[[keybindings]]
key = "Mod4+Ctrl+Tab"
action = "cycle_float:next"

[[keybindings]]
key = "Mod4+Ctrl+Shift+Tab"
action = "cycle_float:prev"

[[keybindings]]
key = "Mod4+Ctrl+space"
action = "toggle_float_visibility"
repeat = false
```

| Setting | Behaviour |
| --- | --- |
| `above_tiles = true` | Keep floats above ordinary tiles even when a tile receives focus. With `false`, unfocused independent floats sit below the tiles. |
| `fullscreen = "on_demand"` | The selected float can cover fullscreen. Return focus to the owner to put it back on top. |
| `fullscreen = "always"` | Keep floats above fullscreen, including when unfocused. |
| `fullscreen = "hidden"` | Keep independent floats below fullscreen and skip them during layer navigation while it covers the View. |
| `remember_focus = true` | Return to the most recent eligible float on the View. With `false`, enter at the first eligible float. |

- `focus_layer` returns to the fullscreen owner or selected tile. With no
  eligible destination it leaves focus alone.
- `cycle_float:next` and `cycle_float:prev` wrap in stable View order.
  Selecting a float does not reshuffle the cycle.
- `toggle_float_visibility` parks independent floats on this View, including
  sticky guests. It preserves their geometry and keeps dialogs of visible
  tiles available. Toggle again to restore visibility, or select a float to
  restore and focus it. Maverick remembers this setting across `restart`.
- In Overview, `Super+Ctrl+Space` hides or restores the same layer. Hidden
  floats have no preview or click target. Cycle overlapping previews with
  `Super+Ctrl+Tab` or `Super+Ctrl+Shift+Tab`, then leave with `Super+O` to
  keep the selected float focused. `Super+E` returns to the selected column.
- A newly mapped unrelated client cannot take input from an exclusive
  fullscreen owner by requesting focus.

For a player that should remain visible while you work in fullscreen, add
a matching rule. `above_fullscreen` overrides the global policy for that
float. Set it to `false` to keep the player below fullscreen instead.
The last matching rule that sets this field wins. The override affects
stacking only. It neither assigns focus nor enables floating by itself.

```toml
[[rules]]
class = "mpv"
float = true
above_fullscreen = true
```

Run `maverick --check-config` and then `maverick reload`. Reload updates
layer settings and stacking overrides on existing clients. Placement rules
such as `float = true` take effect when a window is first managed.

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
| `above_fullscreen` | — | override the [floating layer](#floating-layer) fullscreen policy for a float |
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

Choose a list for each program according to what should happen when you
restart Maverick. Both lists default to empty. Existing configurations that
use only `commands` keep their behaviour.

```toml
[autostart]
commands = [["picom"], ["feh", "--bg-fill", "/path/to/wallpaper.png"]]
managed = [["polybar", "main"]]
```

This starts Picom, sets the wallpaper and launches a panel. Running
`maverick restart` replaces only the panel. Both lists use one array per
invocation. The first string names the executable and each remaining string
is a separate argument. Maverick does not perform shell expansion.
`apps` and `programs` remain aliases for `commands`.

| Event | `commands` | `managed` |
| --- | --- | --- |
| Fresh launch | Run each entry once after X11 setup | Start each distinct entry |
| `maverick reload` | Leave running processes alone | Keep matching children, stop removed entries and start missing ones |
| `maverick restart` | Leave running processes alone, even if layout recovery fails | Stop the old children before re-exec and start the new list after X11 setup |
| Normal WM exit | No stop signal from autostart | Stop the tracked children |

The usual X11 client shutdown and session logout rules still apply. A new
`maverick --replace` is a fresh launch and can run `commands` again.

### Editing a running session

Maverick compares the entire argument list. Reordering entries preserves
their processes. Changing `["polybar", "main"]` to `["polybar", "work"]`
stops the old panel before launching its replacement. New entries wait for
pending stops to finish. Further reloads use the latest valid list.

To stop all managed children, set `managed = []` and reload. Removing the
key has the same effect. Use `maverick --check-config` before reloading.
A missing file or invalid TOML leaves the active configuration intact.
A malformed managed list keeps the previous managed list on reload.
Duplicate managed entries produce a warning and run once. An identical
entry in both lists belongs to `commands`.

Edits to `commands` take effect on the next fresh launch. When moving a
program from `commands` to `managed`, close its existing instance first or
make the change between sessions. Maverick never adopts a running process
by name. If a managed child exits on its own, Maverick retries the entry on
the next valid reload or restart. There is no automatic respawn loop.

### Which programs can be managed?

Use foreground processes that can safely be stopped. Keep editors, terminals
and one-shot commands in `commands`. For a program that forks into the
background, select its foreground mode. Only the direct child is tracked.
Avoid starting the same program through a session service as well.

Managed entries require Linux pidfds and a readable `/proc`. Maverick logs
launch and tracking errors. It sends `SIGTERM` to each retiring child and
escalates to `SIGKILL` after two seconds. It continues handling X11 events
during a reload. If a child still has not exited after the bounded restart
wait, Maverick cancels the restart to avoid a duplicate. Abrupt termination
of Maverick can leave children running.

## Panels and workareas

Use a regular X11 `_NET_WM_WINDOW_TYPE_DOCK` window that publishes
`_NET_WM_STRUT_PARTIAL` or `_NET_WM_STRUT`. With Polybar, put
`override-redirect = false` in its bar section. Maverick leaves
override-redirect windows under the application's control.

A panel may set its reservation after mapping or change it while visible.
Unmapping releases its space. Remapping reads the current values. An
auto-hiding panel that stays mapped should publish the depth of its
remaining reveal strip, or zero to release all space. A valid twelve-value
partial property takes precedence even when all depths are zero. Deleting
it exposes a valid four-value legacy reservation.

Maverick uses one rectangular workarea per output. A strip intersecting
only part of the edge affects that output's entire usable rectangle.
The most restrictive inset wins on each edge. A strip crossing several
monitors affects each one it intersects. A bottom panel 50 pixels tall on
a monitor ending 256 pixels above the desktop bottom reports 306 pixels.
Only 50 are deducted from that monitor. The X11 `_NET_WORKAREA` property
publishes the bounding rectangle across outputs for each desktop.

Tiled and maximized windows and Overview use the available rectangle.
Fullscreen may cover a panel. Leaving fullscreen restores the current
reservation, including changes made while the panel was covered.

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
