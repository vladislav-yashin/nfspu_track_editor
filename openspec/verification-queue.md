# OpenSpec verification queue

The individual change checklists remain authoritative. Archive a change only after its remaining acceptance criteria are met, then validate the updated main specs in strict mode. Use isolated data; checks on a combined build are only evidence for the scenarios that were actually observed.

## Isolated exports and live driving

- [Circuit updates](changes/add-mcp-circuit-update/tasks.md): Nord Eifel barriers and a counted lap are user-confirmed baseline evidence. Still verify output of a successful route replacement in both directions in Enhanced and OpenUnleashed, including a counted opponent lap.

## Implementation and evidence still open

- [Checkpoints](changes/add-mcp-checkpoints/tasks.md) and [spawn positions](changes/add-mcp-spawn-positions/tasks.md): Nord Eifel baseline driving does not verify custom ordered checkpoint gates or independently edited spawn slots. The dedicated MCP tools are not implemented; cross-engine evidence gates still precede implementation.
- [Environment editing](changes/add-mcp-environment-editing/tasks.md): the dedicated sun, colour, fog and precipitation contract is separate from skybox creation and replacement.
- [Staged track installation](changes/add-mcp-staged-track-installation/tasks.md): validate its specific publication, receipt and recovery contract before closing. A successful manual install is not evidence for the staged tools.

The 2026-12-15 locked test and release builds, formatting check, and strict Clippy passed after the lint cleanup.

Bounded HD import and local circuit packing were accepted using current Nord Eifel and existing verification evidence; the owner waived separate drives of obsolete exact exports. See both archived checklists for scope.
