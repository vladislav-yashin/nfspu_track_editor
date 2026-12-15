# OpenSpec verification queue

The individual change checklists remain authoritative. Archive a change only after its remaining acceptance criteria are met, then validate the updated main specs in strict mode. Use isolated data; checks on a combined build are only evidence for the scenarios that were actually observed.

## Deferred or branch-only work

- [Checkpoints](changes/add-mcp-checkpoints/tasks.md) and [spawn positions](changes/add-mcp-spawn-positions/tasks.md): Nord Eifel baseline driving does not verify custom ordered checkpoint gates or independently edited spawn slots. The dedicated MCP tools are not implemented; cross-engine evidence gates still precede implementation.
- [Environment editing](changes/add-mcp-environment-editing/tasks.md): implemented on the integration branch, not main; reconcile and test per-field controls when resumed.
- [Staged track installation](changes/add-mcp-staged-track-installation/tasks.md): implemented on the integration branch, not main; validate publication, receipts and recovery with managed temporary roots when resumed.

The 2026-12-15 locked test and release builds, formatting check, and strict Clippy passed after the lint cleanup.

Bounded HD import and local circuit packing were accepted using current Nord Eifel and existing verification evidence; the owner waived separate drives of obsolete exact exports. See both archived checklists for scope.

Circuit updates were accepted using the isolated MCP route update evidence and prior gameplay checks; repeated runs of the test oval were waived. No in-main feature currently waits on this verification queue.
