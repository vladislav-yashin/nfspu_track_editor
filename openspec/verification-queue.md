# OpenSpec verification queue

The individual change checklists remain authoritative. Archive a change only after its remaining acceptance criteria are met, then validate the updated main specs in strict mode. Use isolated data; checks on a combined build are only evidence for the scenarios that were actually observed.

## Integration status

- The checkpoint and spawn position proposals were withdrawn before implementation. Baseline driving on Nord Eifel did not verify custom gate order or independent spawn slots.
- [Environment editing](changes/archive/2026-12-19-add-mcp-environment-editing/tasks.md) shares sky selection, undo history and export with the sky tools. The archived checklist records the Coastal replay comparison.
- [Staged track installation](changes/archive/2026-12-19-add-mcp-staged-track-installation/tasks.md) includes receipt and recovery checks. Integration tests also verify both geometry markers against the packaged CRP.

The 2026-12-15 locked test and release builds, formatting check, and strict Clippy passed after the lint cleanup.

Bounded HD import and local circuit packing were accepted using current Nord Eifel and existing verification evidence; the owner waived separate drives of obsolete exact exports. See both archived checklists for scope.

Circuit updates were accepted using the isolated MCP route update evidence and prior gameplay checks; repeated runs of the test oval were waived. No in-main feature currently waits on this verification queue.
