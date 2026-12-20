# Build reproducibility

Comparative results (benchmarks, `xtask compare`, differential campaigns) are
only meaningful if the two binaries can be named exactly. Two mechanisms
support that: a manifest per binary, and isolated target directories.

## Identifying an installed build

`maverick --version` keeps the single-line package version. Run
`maverick --build-info` for the revision embedded at compile time, the
architecture and OS, and the selected Maverick features. Neither command
requires an X server. The revision refers to the executable you invoked.

The installer and `cargo xtask release` use the full Git commit ID with
`-dirty` for tracked local changes. Git ignores untracked files for this
marker. Packagers can supply `MAVERICK_BUILD_REVISION` at compile time with
a full 40- or 64-digit hexadecimal Git ID and an optional `-dirty` suffix.
Missing or malformed values yield `unknown`. This is a build label, not
proof of identical binaries. Use the manifest below for artifact comparisons.

## Manifest

```sh
cargo xtask manifest target/release/maverick --profile release
```

It prints `key=value` lines for the checkout commit and dirty state, the
artifact's SHA-256, size and mtime, the toolchain and host triple,
`Cargo.lock`'s hash, and the build inputs that are known: features, profile,
target, linker, `RUSTFLAGS` and `CARGO_TARGET_DIR`. Inputs the command cannot
observe are printed as `unavailable` rather than guessed. The hash comes from
`sha256sum`; when that helper is absent the hash fields say so and the rest of
the manifest is still emitted.

A manifest whose `git_dirty=true` or whose binary SHA differs between two
nominally equal builds is evidence that the comparison is not controlled yet.

## Sharing one target directory between checkouts

**Observed, not assumed.** Two worktrees of this repository were built into
one `CARGO_TARGET_DIR`:

1. `native-rust-suite` (HEAD `0d75bf9`) built first. Binary SHA
   `f11b8222…`.
2. `transactional-lifecycle-v2` (HEAD `d7221f0`) built second with the same
   target directory. Cargo reported `Finished` in 0.05 s, compiled nothing,
   and the binary SHA stayed `f11b8222…`.

The second tree has different content: its `maverick-core/src/lib.rs` hashes to
`a5cfd29a…` instead of `df875b07…`, and it carries a
`maverick-core/src/lifecycle.rs` that the first tree does not. Its source
mtimes were older than the artifacts already in the shared target.

3. The second tree was then built into its own target directory. Cargo
   compiled `maverick-core` and `maverick`, and the binary SHA was
   `d5b5949b…` — different from the reused `f11b8222…`.

So the shared-target build silently attributed the first tree's binary to the
second tree. The cause is Cargo's mtime-based freshness: a source file older
than the existing fingerprint is considered unchanged, even when its content
differs. The path of the checkout is not part of the unit identity, so two
trees can collide.

### Rules

- Give each worktree its own target directory for anything that will be
  compared. A shared target is acceptable only for one tree at a time.
- If sharing is unavoidable, force the packages under comparison to rebuild
  (`cargo clean -p maverick -p maverick-core`, or a fresh target directory)
  and record the manifest before and after.
- Never delete another tree's cache to resolve the collision; isolate the
  build instead.
- Treat equal binary hashes across different commits as a reason to stop and
  check the manifest, not as evidence of equivalence.

## Scope

The reproduction above used debug builds because the collision is a property
of Cargo's fingerprinting, not of a profile. Release comparisons must
additionally record the manifest fields (profile, features, linker,
`RUSTFLAGS`) because those change the artifact even from identical sources.
