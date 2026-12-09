# Migrating from Accordion

`accordion_boost` made the focused column wider than its stored weight: the
projection added a fraction of the workarea to whichever column held focus, so
moving focus silently resized columns. It has been removed. A column's projected
width is now exactly its stored weight, and changing focus never changes a
column's dimensions.

The key is still recognized so an existing file does not fail to load. It is
ignored with an explicit diagnostic that names the alternatives below.

## Replacements

These are different tools, not renamed versions of Accordion:

- **GrowColumn** (`grow_column`, `grow_column_pct`, and the `GrowColumnWindow`
  IPC action) changes a column's width on request. It is explicit: the width
  changes when the user asks, not when focus moves.
- **STILLPOINT** (`stillpoint = true`) changes where the camera settles when the
  focused column is already visible. It moves the viewport, never a client.

Accordion coupled the two implicitly: focus moved, and the layout widened the
focused column. Nothing now reproduces that coupling, by design. If you want a
wide column, grow it; if you want the camera to stop re-centering, enable
STILLPOINT.

## What to expect

- Removing the key changes geometry only if you had set it above `0.0`. With the
  default `0.0` the projection is unchanged.
- A file that still sets it loads normally and logs one warning.
- No persisted state carried the boost, so restart and reload need no migration.
