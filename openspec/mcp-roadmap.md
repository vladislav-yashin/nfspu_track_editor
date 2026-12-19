# MCP expansion plan

The original plan covered 24 tools in 17 proposals. Changes 01–15 are archived. The checkpoint and spawn position proposals were withdrawn before implementation.

## Integration order and feasibility

The table records the original integration order. Follow the links for the archived requirements and verification results.

| Order | Change | Tools | Prerequisite or main constraint |
| --- | --- | --- | --- |
| 01 | [edit-history](changes/archive/2026-12-15-add-mcp-edit-history/proposal.md) | `undo`, `redo` | Reuse Document stacks and toolbar cleanup. Establish shared revision semantics. |
| 02 | [track-geometry](changes/archive/2026-12-15-add-mcp-track-geometry/proposal.md) | `get_track_geometry` | Read committed source records with explicit coverage. Establish IDs for mesh tools. |
| 03 | [racing-line-read](changes/archive/2026-12-15-add-mcp-racing-line-read/proposal.md) | `get_racing_line` | Preserve native XZ and authored XYZ. Distinguish missing and malformed data. |
| 04 | [track-selection](changes/archive/2026-12-15-add-mcp-track-selection/proposal.md) | `list_tracks`, `open_track` | Use current installation discovery. Prevent recovery writes and dirty document loss. |
| 05 | [viewport-screenshot](changes/archive/2026-12-15-add-mcp-viewport-screenshot/proposal.md) | `get_viewport_screenshot` | Requires a live render pass and a bounded reply queue. |
| 06 | [asset-preview](changes/archive/2026-12-15-add-mcp-asset-preview/proposal.md) | `get_asset_preview` | Reuse 05 for PNG delivery. Isolate model rendering and preserve texture alpha. |
| 07 | [batch-edit](changes/archive/2026-12-15-add-mcp-batch-edit/proposal.md) | `batch_edit` | After 01. Start with six reversible operations and test rollback before expanding. |
| 08 | [collision-topology](changes/archive/2026-12-15-add-mcp-collision-topology/proposal.md) | `create_collision_edges`, `delete_collision_edges` | After 01 and 07. Keep existing replacement semantics and remap dense IDs. |
| 09 | [circuit-update](changes/archive/2026-12-16-add-mcp-circuit-update/proposal.md) | `update_circuit` | After 02, 03 and 08. Regenerate authored circuits and reject destructive override conflicts. |
| 10 | [object-transforms](changes/archive/2026-12-15-add-mcp-object-transforms/proposal.md) | `scale_object`, `duplicate_object`, `snap_object_to_ground` | After 01. Respect SCN layout, linked parts and drivable ground. |
| 11 | [mesh-editing](changes/archive/2026-12-15-add-mcp-mesh-editing/proposal.md) | `edit_mesh` | After 01, 02 and 10. Use private assets for individual static visual placements. |
| 12 | [surface-materials](changes/archive/2026-12-15-add-mcp-surface-materials/proposal.md) | `assign_texture`, `edit_uv` | After 11. Preserve other instances and split shared corners as needed. |
| 13 | [terrain-editing](changes/archive/2026-12-15-add-mcp-terrain-editing/proposal.md) | `edit_terrain` | After 11. Only verified independent visual ground, including imported tiles. |
| 14 | [environment-editing](changes/archive/2026-12-19-add-mcp-environment-editing/proposal.md) | `set_environment` | After 01. Verify each supported sky field through staged round trips. |
| 15 | [staged-track-installation](changes/archive/2026-12-19-add-mcp-staged-track-installation/proposal.md) | `install_track`, `uninstall_track` | After 04. Check Track Loader compatibility in a separate managed staging root. |
| 16 | checkpoints (withdrawn) | `set_checkpoints` | Blocked before implementation. After 09 and user evidence of ordered gates during ordinary races. |
| 17 | spawn-positions (withdrawn) | `set_spawn_positions` | Blocked before implementation. After 09 and user evidence of independent grid overrides. |

## Parallel preparation for tasks-orchestrator

All proposals ultimately touch the MCP router. Running whole changes concurrently would overlap in `src/mcp.rs`. Integrate changes sequentially in the order above. Use at most three isolated work streams for independent tasks with verified disjoint production files. The following waves are candidates for fixture preparation and isolated logic only. Recompute file ownership from current task text and code before each wave. A prerequisite must already be integrated before dependent work starts.

| Wave | Independent work candidates | Keep sequential |
| --- | --- | --- |
| A | 01 history behavior, 02 geometry fixtures, 03 directional LSP fixtures | Document and gameplay snapshot access |
| B | 04 discovery fixtures, 05 image bounds and orientation, 14 sky format fixtures | UI dispatch, document replacement and shared renderer state |
| C | 06 model framing, 07 compound replay tests, 15 staging ownership fixtures | Shared history, texture catalog and package publication |
| D | 08 EDG byte preservation, 10 GEOM layout tests | Collision lookup and document history |
| E | 09 road regeneration, 11 visual mesh decoding once 10 is integrated | CRP writers, import identities and staging |
| F | 12 UV seam fixtures, 13 terrain boundary fixtures | Private asset allocation and mesh serialization |

Freeze shared ID semantics before 11. Within one revision, a mesh, polygon or vertex exposed by 02 must identify the same source element in 11–13. A successful write invalidates outstanding pages. Check interactions between direct EDG edits and 09, scaled clones and 11–13, and pending environment edits and package export. Reopen staged outputs and compare untouched resources.

Keep router registration, `src/document.rs`, shared UI changes, dependency files, README and spec synchronization under one writer. Re-read OpenSpec task descriptions before assigning work. Code branches and commits require separate consent. The repository uses Cargo for verification. Run `cargo test --locked`, `cargo build --release --locked` and strict change validation at integration. Leave manual checks open until confirmed.

## Runtime evidence

For 16 and 17, collect evidence independently in the original PC v3.5 game with Enhanced and in OpenUnleashed using isolated data. A successful parse, editor preview or generated file cannot establish runtime consumption. Keep each setter blocked until the user confirms the corresponding gameplay behavior. Never modify a source installation.
