# Repository preservation record (2026-12-05)

This record documents the preservation performed before the
`engineering/native-rust-suite` branch was created. The bundle is intentionally
outside the repository and is not published.

## Verified bundle

| Field | Value |
| --- | --- |
| Path | `/home/axiom/Proyectos/Maverick-preservation/maverick-all-refs-2026-12-05.bundle` |
| Size | 21 MiB |
| SHA-256 | `f2189da6d93b6f98038ac9e9d33b4b5153027ea8584947c3a5ce5678581c6176` |
| Contents | 28 refs, complete history (`git bundle verify`) |
| Recovery check | Cloned into an isolated temporary repository; `git fsck --full` clean; tips for `main`, `engineering/control-automation-v2`, `engineering/transactional-restart-v1`, `backup/mission-rust-x11-testkit`, `engineering/stage19-integration` and tag `v1.1.1` all present by object ID |

Preserved refs include `main` (`3749bfe`),
`engineering/control-automation-v2` (`ce2c13b`),
`engineering/transactional-restart-v1` (`95ef006`),
`backup/mission-rust-x11-testkit` (`1285a18`), every other local branch, all
remote-tracking refs, tag `v1.1.1`, and the two registered worktree HEADs.

The untracked `AGENTS.md` is not part of a Git bundle. It was copied
separately to
`/home/axiom/Proyectos/Maverick-preservation/AGENTS.md.untracked-2026-12-05`
(SHA-256 `d935acc95b77f75f5ab1e92bbe19c4cbf637c77dea0832dcfcfe791aa2ceadd7`).

The original working tree was not modified by preservation.

## Evidence commits on `engineering/control-automation-v2`

These four commits are exclusive to `engineering/control-automation-v2` on top
of `main`. They remain reachable on that branch and in the bundle; they were
not copied into the new engineering branch.

| Commit | Content | Classification | Decision |
| --- | --- | --- | --- |
| `4fb8845` | TLA+ specifications, traces, Verus models, reports under `research/formal/` | Formal research; historical evidence | Preserve in place. Not product code. |
| `b5d7044` | X11 benchmark results, raw data, plots, manifests and the measurement scripts captured at measurement time | Verifiable benchmark plus historical evidence | Preserve in place. Logs/plots are not imported indiscriminately. |
| `26ff42c` | Architecture explainer, archive README and `simplify-safe-proposal.patch` | Formal research; proposal | Archive only. The proposal was not applied. |
| `ce2c13b` | Local latency capture log | Historical benchmark evidence | Preserve in place. |

`26242ba` (`fix(core): bound circular navigation arithmetic`) is byte-for-byte
equivalent to `main`'s `e824373`: the patch diff of both commits is identical.
It was therefore not reapplied to the new branch.

## Testkit branch

`backup/mission-rust-x11-testkit` (`1285a18`) is preserved intact. Its ten
exclusive commits are analysed in
[`native-suite.md`](native-suite.md#testkit-provenance). Only the isolated Xvfb
fixture, watchdog ownership, support-module split and stacking observations were
adapted into `maverick-testkit`; the branch was not merged wholesale.

## Base of the new branch

`engineering/native-rust-suite` was created from local `main` at
`3749bfec688ece38c2d6f14522e25b9f12311c4a` in an isolated worktree
(`/home/axiom/Proyectos/Maverick-worktrees/native-rust-suite`). `main` was not
advanced, and no branch was reset, rebased or force-pushed.
