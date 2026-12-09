# Migrating from `layout` / `set_layout`

`LayoutKind` still describes the one layout Maverick has, `Column`, and the
control socket still reports `"layout":"column"` where it did before. What was
removed is the *stored* layout tag and the action that assigned it.

## What changed

- `Workspace::layout` no longer exists. There was only ever one value, so the
  field carried no information and every branch on it was dead.
- The `layout` and `set_layout` action verbs are gone, from both the TOML
  `[[keybindings]]` action strings and the IPC `dispatch` / operation path.
- `Super+T` is still bound, but to `center_focused_column`: it re-centers the
  scroll camera on the focused column. That camera retarget was the only
  observable effect of the old action beyond assigning the sole layout.

## What to do with an old file or script

- `action = "layout:column"` or `action = "set_layout:column"` → use
  `action = "center_focused_column"` if you wanted the recenter, or delete the
  binding if you only wanted to assert the (only) layout.
- IPC `dispatch layout column` → `dispatch center_focused_column`, or drop it.
- Anything reading `layout` from state JSON keeps working: the field is still
  emitted with the constant value `"column"`.

## Not equivalent

`CenterFocusedColumn` moves the camera; it does not select a layout. There is no
second layout to select.
