# OpenSpec verification queue

The individual change checklists remain authoritative. Archive a change only after its remaining acceptance criteria are met, then validate the updated main specs in strict mode. Use isolated data; checks on a combined build are only evidence for the scenarios that were actually observed.

## Editor UI session

- [Asset preview](changes/add-mcp-asset-preview/tasks.md): compare a textured imported tag and an existing library tag with the creation dialog; verify the main viewport did not change.
- [Viewport screenshots](changes/add-mcp-viewport-screenshot/tasks.md): compare the live viewport with a capture after an edit at two DPI scales; check that editor UI is absent.
- [Track selection](changes/add-mcp-track-selection/tasks.md): open from an empty session, switch cleanly, and check visible geometry and reset selection.

## Isolated exports and live driving

- [Circuit updates](changes/add-mcp-circuit-update/tasks.md): both directions in Enhanced and OpenUnleashed; verify barriers and a counted opponent lap.
- [RMth bindings](changes/fix-rmth-stream-binding/tasks.md): re-export the original MASK asphalt fixture without hand edits and verify player and opponent driving in Enhanced.
- [Bounded HD import](changes/import-bounded-hd-glb/tasks.md), [runoff collision](changes/import-runoff-collision/tasks.md), [spatial visual packing](changes/pack-local-circuit-visuals/tasks.md): keep the exact export, build and target engine tied to each result. A lap on a different export does not close these checks.

## Implementation and evidence still open

- [Checkpoints](changes/add-mcp-checkpoints/tasks.md) and [spawn positions](changes/add-mcp-spawn-positions/tasks.md): the manual cross-engine evidence gates precede implementation.
- [Environment editing](changes/add-mcp-environment-editing/tasks.md): the dedicated sun, colour, fog and precipitation contract is separate from skybox creation and replacement.
- [Staged track installation](changes/add-mcp-staged-track-installation/tasks.md): validate its specific publication, receipt and recovery contract before closing. A successful manual install is not evidence for the staged tools.

The 2026-12-15 locked test and release builds and formatting check passed. Strict Clippy did not pass on Rust 1.99: diagnostics point to intro_camera.rs, knockable.rs and a test in crp_export.rs. The RMth change requires strict Clippy and retains that unchecked task.

The combined Nord Eifel race is not evidence that the earlier untouched
HD fixture was driven. It does use collision EDG bytes identical to its
staged MCP export, and offline contact probes pass. The in-game shoulder
check still needs an observed drive onto the shoulder and contact at the
actual barrier rather than at the asphalt edge.
