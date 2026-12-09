# AGENTS.md

Guidance for automated and human contributors working on Maverick. See
[CONTRIBUTING.md](CONTRIBUTING.md) for workflow and [docs/](docs/) for design.
This file states the rules that are easy to break accidentally.

## Architecture

- `maverick-core` is the pure domain: `State`, `Monitor`, `Workspace` (a View),
  `ViewId`, `ViewNavigator`, `Column`, `Client`, `Rect`. It has no X11, clock,
  filesystem or process access.
- `src/backend/x11` is the X11 backend. `maverick-x11` owns the Xlib/XCB
  bootstrap. `maverick-sys` is the OS boundary (signals, `poll`, identity,
  control protocol). `maverick-toml` parses configuration. `xtask` and
  `maverick-testkit` are development infrastructure.
- `maverickctl` is an independent client with its own workspace and lockfile.
  It never links the WM, `maverick-sys` or X11.

## Invariants

- **One authoritative source of State.** `maverick-core` defines the domain
  state; X11 state is a cache materialised from it.
- **The X11 backend is independent of the domain.** Domain code must not depend
  on X11 types, and the backend must not invent a second truth.
- **One authoritative X11 connection.** A single Xlib `Display*` whose event
  queue is owned by XCB. Do not open a second display or a second socket reader.
- **One reconciler.** `src/backend/x11/reconciler.rs` turns a `DesiredState`
  into the difference applied through `ConfigureWindow`. Do not add a parallel
  path that writes geometry directly.
- **Respect dimensional preferences.** Column widths, gap and border settings,
  and row weights come from configuration/state; do not hard-code geometry.
- **Views are logical.** A View is not an X11 window. View identity is never
  reused. Layout must not add, remove or re-home clients.
- **Presentation is separate from layout.** Fullscreen and maximize are applied
  after layout by `present`, not as alternate layouts.

## MSRV and toolchain

- Rust **1.85** (`rust-version` in `Cargo.toml`), edition 2021.
- Do not raise the MSRV or change the edition without checking CI and
  downstream users.
- No dependency without a concrete justification; prefer the standard library
  or an existing workspace crate.

## Build and test

Required before a change is considered complete:

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --all-features --locked
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
cargo test -p maverick --all-targets --no-default-features --locked
cargo test -p maverick --features control-ipc --all-targets --locked
cargo doc --workspace --no-deps
cargo xtask test all
```

X11 suites need `Xvfb`; they start their own server through
`maverick-testkit`. Use the native Rust tests first; the Python/Bash/C harnesses
in `tests/` are transitional and must not be retired without verified parity.

## Code style

- Rust 2024-style clarity on an edition-2021 tree: explicit ownership, small
  modules, types that make invalid states hard to represent.
- Comments explain contracts, invariants and non-obvious reasons, not syntax.
- Public APIs document semantics, errors and safety requirements. Every
  non-trivial `unsafe` block needs a `// SAFETY:` argument.
- No `unwrap`/`expect`/`panic!` for recoverable failures in production paths.
- No `#[allow(...)]`, warning suppression or disabled lint to hide a problem.
- No TODO/FIXME/stub/dead code in delivered changes. Remove unused code rather
  than silencing it.

## Security and X11

- Treat FFI, raw pointers, lifetimes, alignment and buffer bounds as
  correctness-critical; keep unsafe regions small and auditable.
- The control socket is private (`0700` directory, `0600` socket) and
  peer-checked with `SO_PEERCRED`. Preserve that boundary.
- The prefix is a hard boundary for the installer: no `sudo`, no writes outside
  it except the documented user configuration and `PATH` block.
- Do not weaken EWMH/ICCCM error handling to silence a failure.

## Generated files and artifacts

- `/target` is ignored. Do not commit build output, logs, CSV/TSV, traces,
  snapshots, bundles, recordings or benchmark evidence.
- `proptest-regressions/` and `*.proptest-regressions` are tracked test inputs;
  keep them.
- C probe binaries compiled from `tests/*.c` are ignored; their sources are
  tracked.
- Update `Cargo.lock` only for the change at hand, never as an incidental
  dependency refresh.

## Publication

- Do not push, force-push, rewrite history, create tags or open PRs without
  explicit authorization.
- Do not delete branches, remote or local, on your own.
- Do not claim a test, benchmark or CI run passed unless it was actually run and
  its result checked. Distinguish local validation from GitHub Actions.
- Keep internal research, campaign records and personal paths out of the
  repository.
