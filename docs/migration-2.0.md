# Migrating to Maverick 2.0

[Maverick](../README.md) · [Guía en español](migration-2.0.es.md)

## Upgrade from 1.1.1

Back up your TOML and edit a copy. The installer preserves existing settings.
Use the new binary to check the copy before starting a fresh session.

```sh
maverick --build-info
maverick --check-config ./config-2.0.toml
```

The [1.1.1 sample](https://github.com/Azytar/Maverick/blob/v1.1.1/config/config.toml)
produces two warnings and three binding errors. Maverick still starts with the
valid entries. The checker returns a nonzero status until you fix all five.

| Entry in the 1.1.1 sample | What to change |
| --- | --- |
| `[general].theme` | Remove the preset. Keep explicit border colors under `[colors]`. |
| `[general].accordion_boost` | Delete the key. See [column sizing](#accordion) if you used a positive value. |
| `Super+T` with `layout:column` | Use `action = "center_focused_column"` to recenter, or remove the binding. |
| `Super+Z` and `Super+Shift+Z` with `viewport_zoom` | Delete both complete `[[keybindings]]` entries. Overview still has its own scale. |

Keep the other entries, including any custom rules. If you use the old
shortcut list, the new default bindings will only be added when you enable
`inherit_keybindings = true`. Review [the keymap](#keymap-and-actions) first.

Once the checker reports a clean file, install the copy as your configuration.
Keep the backup and an alternate login available. Update scripts that call
[`maverickctl`](#switching-from-maverickctl) and start a new X11 session.
To roll back, restore the 1.1.1 binary and the original TOML together, then
start a fresh session.

## Compatibility

Compatibility is stated per item: **demonstrated** means it was exercised by a
test or a documented run, **expected** means the code or format is designed for
it but no end-to-end run was performed.

## Shortcuts and autostart

Maverick 2.0 includes four [floating shortcuts](controls.md#floating-windows). If your
TOML replaces the default keymap, copy the bindings you want from
[config/floating.toml](../config/floating.toml). If you inherit defaults,
your existing shortcuts still win. Check for conflicts with desktop hotkey
tools or input methods that already use `Super+Space`.

Move foreground programs that should follow Maverick into
`[autostart].managed`. Keep session programs that must survive a restart
in `commands`. Avoid listing a command in both lists.

To add media shortcuts alongside the built-in bindings, set
`inherit_keybindings = true` in `[general]`. Leave it unset for a complete
custom keymap. See the [configuration guide](configuration.md#laptop-and-media-keys).

Check the new binary with `maverick --build-info` and your configuration with
`maverick --check-config`. Start the new executable in a test session before
using its new options. Reloading configuration alone keeps the running binary.

## Keymap and actions

| 1.x | 2.0 | Notes |
| --- | --- | --- |
| `Super+T` assigned the sole layout | `Super+T` recenters the camera on the focused column | `center_focused_column` |
| `Super+Ctrl+J` collapsed a column | `Super+Ctrl+J` shrinks row height | `CollapseColumn` is `Super+Ctrl+C` |
| — | `Super+Ctrl+K` grows row height | `resize_row:10` |
| — | `Super+Ctrl+W` resets row height | `reset_row_height` |
| — | `Super+Ctrl+E` equalizes rows | `equalize_rows` |
| — | `Super+Alt+H` / `L` consumes a tile | aliases `Super+Ctrl+[` / `]` |
| — | `Super+Alt+Shift+H` / `L` expels a tile | aliases `Super+Alt+[` / `]` |

See the [full keymap](controls.md) and the [sample configuration](../config/config.toml).
`Super+J` / `K` still move within the rows of a column; the vertical resize
moved to `Super+Ctrl+J` / `K`.

## Retired configuration

- **`accordion_boost`** is removed. It widened the focused column on top of
  its stored weight, so moving focus resized columns. The key is still
  recognized but ignored with a diagnostic. Use `grow_col` /
  `grow_column_pct` for an explicit width change, and `stillpoint = true` if
  you want the camera to stop recentering. No persisted state carried the
  boost, so restart and reload need no migration. See [Accordion](#accordion).
- **Viewport Zoom** and the `viewport_mode` and `page_zoom` workspace fields
  are retired. Restart retains the old slots, writes settled defaults and
  validates and discards legacy values on read. Overview uses its own scale.
  The decoder tests exercise the legacy zoom slots.
- **`view_return` / `Action::ViewReturn`** is retired. The `ViewNavigator`
  keeps only `current`; the origin slot in the restart handoff is still read
  and validated but discarded. Restart handoff version and word order are
  unchanged.
- **`layout` / `set_layout`** have been retired. Use `center_focused_column`
  to recenter the camera. See [Layout](#layout--set_layout).
- **`overview_min_scale`** is the canonical name for the Overview scale
  floor. `overview_zoom_min` is still accepted as an alias; when both appear,
  the canonical key wins and a disagreement is diagnosed.

Explicit settings always replace compiled defaults. If a file sets a value,
that value applies; omitted options keep their defaults.

## Rows and RIBBON

RIBBON is weighted row tiling: a column is a vertical stack of rows, each row
has a weight, and the column's projected width is exactly its stored weight.
Row actions (`resize_row`, `reset_row_height`, `equalize_rows`) change those
weights explicitly. Consume merges the focused tile into the adjacent column;
expel extracts it into its own column. Neither rewrites a surviving column's
width.

## Persistence and rollback

The restart handoff is version 1 and backward-readable: retired fields are
written in their canonical current form and legacy words are consumed and
validated on decode. Round-trip, legacy-zoom, row-weight-extension and
malformed-input tests pass (**demonstrated**).

In Maverick 2.0, `maverick restart` executes `/proc/self/exe`. Replacing or
unlinking the installed file cannot switch an active session to a different
build. After an upgrade or downgrade, start a fresh session to run the
installed binary. A cold start discards any old restart property.

## Rust API

- `ViewNavigator` is the canonical type; `Carousel` remains a type alias.
  `Monitor::carousel` becomes `Monitor::view_navigator` (a field rename cannot
  be aliased). `Monitor::new` is the normal constructor.
- `Workspace::layout` no longer exists; there is no stored layout tag.
- `Action::ViewReturn` no longer exists.
- `LayoutKind::Column` remains the sole layout variant.
- The control modules in `maverick-sys`, `Effect::PublishIpcState`,
  `Client::pid` and `State::status` have been removed.

## Switching from maverickctl

Build and install Maverick with `./installer/install.sh`. The former
`--minimal` and `--with-control` options are gone. Start the new WM once
before trying the new commands. An older running WM cannot receive them.

| Previous command | Replacement |
| --- | --- |
| `maverickctl reload` | `maverick reload` |
| `maverickctl restart` | `maverick restart` |

The commands use the screen selected by `DISPLAY`. They return an error
if no compatible WM is available. A zero exit status confirms delivery
to the X server. Check `maverick --check-config` before reloading.

Scripts that use `msg`, JSON queries, subscriptions or nested session
management need to change. The socket and instance registry are gone.
Use `[[keybindings]]` for window actions, `Super+Shift+Q` to quit, and X11
properties such as `_NET_CLIENT_LIST` to inspect managed windows.

The installer preserves your configuration unless you opt to replace it.
It removes an older `maverickctl` only if the file is an owned regular file
and its checksum matches the previous installation manifest. It leaves
modified files and symlinks in place.

---

## Accordion

`accordion_boost` made the focused column wider than its stored weight: the
projection added a fraction of the workarea to whichever column held focus, so
moving focus silently resized columns. It has been removed. A column's
projected width is now exactly its stored weight, and changing focus never
changes a column's dimensions.

The key is still recognized so an existing file does not fail to load. It is
ignored with an explicit diagnostic that names the alternatives.

### Replacements

These are different tools, not renamed versions of Accordion:

- **Column resizing** (`grow_col` and `grow_col_pct`) changes the width
  when you request it.
- **STILLPOINT** (`stillpoint = true`) changes where the camera settles when
  the focused column is already visible. It moves the viewport, never a
  client.

Accordion coupled the two implicitly: focus moved, and the layout widened the
focused column. Nothing now reproduces that coupling, by design.

### What to expect

- Removing the key changes geometry only if you had set it above `0.0`. With
  the default `0.0` the projection is unchanged.
- A file that still sets it loads normally and logs one warning.
- No persisted state carried the boost, so restart and reload need no
  migration.

## Layout / `set_layout`

`LayoutKind::Column` is the sole layout. Maverick no longer stores a
per-View layout tag or accepts an action to assign one.

- `Workspace::layout` no longer exists. There was only ever one value, so the
  field carried no information and every branch on it was dead.
- The `layout` and `set_layout` verbs are gone from `[[keybindings]]`.
- `Super+T` is still bound, but to `center_focused_column`: it re-centers the
  scroll camera on the focused column.

With an old file or script:

- `action = "layout:column"` or `action = "set_layout:column"` → use
  `action = "center_focused_column"` if you wanted the recenter, or delete the
  binding if you only wanted to assert the (only) layout.

`CenterFocusedColumn` moves the camera; it does not select a layout. There is
no second layout to select.

## ViewNavigator

The type that tracks a monitor's selected View is `ViewNavigator`
(formerly `Carousel`), reached through `Monitor::view_navigator` (formerly
`Monitor::carousel`). It holds the **current** View and the operations that
move between Views. The origin return point was retired with `ViewReturn`. It
never rotates, animates or reorders anything.

### Rust API

- `maverick_core::ViewNavigator` is the canonical type.
- `maverick_core::Carousel` remains as a type alias, so imports and type
  annotations keep compiling.
- Field access changes: `monitor.carousel` becomes `monitor.view_navigator`.
  A type alias cannot preserve field access, and struct-literal construction
  of `Monitor` must use the new field name. `Monitor` is normally built by the
  backend through `Monitor::new`, not by literals.
- The methods `current`, `is_empty`, `mint`, `attach`, `detach`,
  `current_index`, `index_of`, `goto`, `next` and `previous` keep their names
  and contracts.

### Not changed

- `Action::ViewReturn` and the origin View were retired separately: the
  navigator now keeps only `current`, and the origin word in the restart
  handoff is still read and validated but discarded.
- The restart handoff format is unchanged. It keeps the same version and word
  order; the origin slot now carries the current View.
- This rename leaves CLI verbs and TOML keys unchanged.
- View identity, View order and circular navigation are unchanged. The rename
  moves no pointer and changes no successor rule.
