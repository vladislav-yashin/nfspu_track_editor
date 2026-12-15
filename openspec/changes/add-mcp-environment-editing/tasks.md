# Tasks

## 1. Implementation and focused checks

- [ ] 1.1 Build synthetic sky fixtures and bind sun, colour, fog and precipitation selectors to the pinned reader. Document verified versions, units and ranges. Test byte preservation, key interpolation and unknown layouts.
- [ ] 1.2 Add context reporting, patch validation, one reversible command and MCP registration. Test mixed patches, invalid keys, no-ops, stale requests, undo, redo and unsaved-state protection.
- [ ] 1.3 Integrate pending bytes into stock staging and both loader export paths. Reopen outputs with renamed files and test partial groups, changed sources and unchanged `.env` archives.
- [ ] 1.4 Document supported fields and limitations in the MCP documentation.

## 2. Verification

- [ ] 2.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-environment-editing --strict`.
- [ ] 2.2 Manual user check. Verify sun direction, sky colour, fog and precipitation at controlled slices in isolated OpenUnleashed data.

Branch status on 2026-12-16: orch/add-mcp-environment-editing/integration (5e41920) implements 1.1-1.4 and its branch checklist records those tasks complete. The code is not in main or the installed editor. Reconcile with current main and verify 2.1-2.2 before closing. A whole-skybox replacement is not evidence for per-field editing.
