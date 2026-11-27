# Proposal

## Why

A track's visual model, drivable surfaces, barriers, start, direction, and racing lines are currently generated together from a minimal route, and an agent cannot adjust them separately after inspection. EDG records can only be changed one at a time in the UI, surface types are fixed by the template material, and there is no way to ask why a wall contact will or will not happen at a specific point.

## What Changes

- Extend the circuit route and gameplay model with per-section drivable surface types, an explicit start position and direction, and optional forward/backward racing lines.
- Generate road collision materials from the requested surface types, using the existing CRP material flags nibble. Surface type 0 remains non-drivable.
- Add batch replacement of existing EDG records through shared document history. Preserve the EDG header, record order, and bytes outside changed fields; adding or removing records is out of scope.
- Add MCP operations to list surface assignments, list collision edges, replace collision edges in a batch, set the start and direction, and set racing lines.
- Add a collision probe that uses the pinned `nfs-physics` collision grid and wall code. It SHALL report the drivable patch and height, the crossed edge and its material, whether the wall test was skipped because the body corner is on a drivable patch, whether the push target has a drivable patch, and whether the contact is therefore suppressed or reduced.
- Allow generated barrier configuration such as side offsets, gaps, and wall materials without hand-editing EDG files.
- Keep the physical road generated from route data even when imported GLB visuals provide the road surface.
- **BREAKING**: none; existing route JSON without the new fields keeps its current behavior.

## Capabilities

### New Capabilities

- `track-gameplay-editing`: inspection and editing of drivable surfaces, collision barriers, start and direction, racing lines, and collision-contact probes through the shared document model and MCP.

### Modified Capabilities

- `playable-circuit-creation`: route generation SHALL accept surface assignments and explicit start/racing-line data and SHALL keep generated barrier configuration consistent with the physical road.
- `editor-mcp`: the MCP endpoint SHALL expose the gameplay-data operations and the collision probe.

## Impact

- `src/circuit.rs`: route fields, surface materials, start trigger scenes, racing lines, barrier configuration.
- `src/crp_export.rs`: multiple road materials with surface flags and article assignment.
- `src/collision_edges.rs` and `src/document.rs`: batch edge edits, one undo step, validation and serialization.
- `src/mcp.rs`: new tools and structured probe results.
- `Cargo.toml`: direct `nfs-physics` dependency at the pinned Open-Unleashed revision.
- Tests for surface assignment, batch edge replacement, start/line generation, probe reasons, and staged round trips.
- Documentation in `README.md` and `openspec/specs/playable-circuit-creation/spec.md` after syncing.
