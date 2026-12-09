# View navigator migration

The type that tracks a monitor's selected View is now `ViewNavigator`
(formerly `Carousel`), and it is reached through `Monitor::view_navigator`
(formerly `Monitor::carousel`). The new name states what the type does: it
holds the **current** View, the **origin** return point, and the operations
that move between them. It never rotates, animates or reorders anything.

## Rust API

- `maverick_core::ViewNavigator` is the canonical type.
- `maverick_core::Carousel` remains as a type alias, so imports and type
  annotations keep compiling.
- Field access changes: `monitor.carousel` becomes `monitor.view_navigator`.
  A type alias cannot preserve field access, and struct-literal construction
  of `Monitor` must use the new field name. `Monitor` is normally built by the
  backend through `Monitor::new`, not by literals.
- The methods keep their names and contracts: `current`, `origin`, `is_empty`,
  `mint`, `attach`, `detach`, `current_index`, `index_of`, `goto`, `next`,
  `previous` and `return_to_origin`.

## Not changed

- `origin()`, `return_to_origin()` and `Action::ViewReturn` are retained. Their
  future is evaluated separately; this rename does not retire them.
- The restart handoff format is unchanged. It keeps the same version and word
  order, and the historical origin word is still written and validated.
- No IPC field, CLI verb or TOML key changes.
- View identity, View order and circular navigation are unchanged. The rename
  moves no pointer and changes no successor rule.
