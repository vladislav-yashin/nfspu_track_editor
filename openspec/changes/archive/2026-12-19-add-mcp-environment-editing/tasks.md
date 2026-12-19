# Tasks

## 1. Implementation and focused checks

- [x] 1.1 Build synthetic sky fixtures and bind sun, colour, fog and precipitation selectors to the pinned reader. Document verified versions, units and ranges. Test byte preservation, key interpolation and unknown layouts.
- [x] 1.2 Add context reporting, patch validation, one reversible command and MCP registration. Test mixed patches, invalid keys, no-ops, stale requests, undo, redo and unsaved-state protection.
- [x] 1.3 Integrate pending bytes into stock staging and both loader export paths. Reopen outputs with renamed files and test partial groups, changed sources and unchanged `.env` archives.
- [x] 1.4 Document supported fields and limitations in the MCP documentation.

## 2. Verification

- [x] 2.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-environment-editing --strict`.
- [x] 2.2 Manual user check. Verify sun direction, sky colour, fog and precipitation at controlled slices in isolated OpenUnleashed data.

The user confirmed the Coastal replay comparisons in OpenUnleashed 0.1.5. Matched runs at 4 and 15 seconds used camera 2, with sky level 0 for the background colour comparison. Restoring the original sky reproduced the baseline frames byte for byte.
