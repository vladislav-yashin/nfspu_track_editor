# Design

## Context

See `proposal.md` for motivation. `Circuit` currently carries an ID, width, centerline or measured road edges, and a visual-road flag. `circuit::generate` derives one road material, continuous barriers on both sides, an identical `.lsp` for both directions, an empty `_fstart.scn`/`_bstart.scn`, and registration data. `CollisionEdges` holds the source EDG bytes and a map of edited records; `Document::edit_edge` commits one edge at a time. The editor already builds a collision grid through `nfs-assets::TrackGeometry::collision_grid`, and the pinned Open-Unleashed contains `nfs-physics` with the wall and patch queries.

## Goals / Non-Goals

**Goals:**

- Make surface type, barriers, start/direction, and racing lines first-class generated circuit data.
- Provide atomic batch EDG replacement through the shared document history.
- Expose the operations through MCP with current document/revision checks.
- Report the exact Open-Unleashed wall-contact conditions at a point.
- Keep existing route JSON behavior when the new fields are absent.

**Non-Goals:**

- Adding or removing EDG records; this change replaces existing records only.
- Editing start scenes or `.lsp` files for arbitrary installed tracks outside the generated-circuit workflow.
- Full vehicle simulation, damage, or AI lap execution.
- A new UI editor beyond the operations needed to share document behavior.
- Guaranteeing identical physics in both engines; the probe models the pinned Open-Unleashed code.

## Decisions

### Extend the route model, not a separate gameplay file

Add optional fields to the route JSON: surface assignments, start position/direction, racing lines, and barrier configuration. `Circuit::slices()` keeps its current validation and supplies defaults. Rationale: one input document describes the circuit and its gameplay; existing routes remain valid.

Alternative considered: a separate gameplay JSON. That adds a second source of truth and makes staging more complex.

### Build surface materials by cloning the template

The generated road currently uses one opaque asphalt material. For each requested surface type, clone the template material, keep the texture and render method, and set the flags low nibble to the requested type. Assign the material per road primitive. Rationale: the collision grid already reads the material flags nibble; this is the smallest change that preserves rendering.

Risk: the exact visual material for grass/dirt/snow may need a different texture or render method. The first implementation can keep the template texture and document that surface type changes physics, not appearance. A later change can map surface types to templates.

### Generate a real start trigger

Write a minimal `TRIGGER_ELEMENT` into `_fstart.scn` and `_bstart.scn` with the start position and orientation. The pinned Open-Unleashed `start_slice` only needs a trigger whose first parameter token is `2` and whose position resolves to a slice; the remaining token shape can be copied from a known-good stock scene. Test in both engines because the token line is only partially understood.

Begin the exported CRP slice table at the resolved explicit start slice. The backwards grid rule mirrors the start slice around index zero, so a trigger at an arbitrary nonzero slice would move the reverse grid to a different part of the course. Rotate both LSP files with the slice table so each point remains associated with its physical slice. Keep road article order, EDG records, and author-facing route section IDs in their original order.

### Batch EDG replacement through one edit

Add `CollisionEdges::set_many` and a document-level edit that stores before/after records for every changed ID. Validation runs over the whole batch before any mutation. Serialization keeps the current in-place field patching, so the header, record count, and untouched bytes remain identical. Adding/removing records needs a new EDG writer and is explicitly out of scope.

### Probe the pinned physics conditions

Add a direct `nfs-physics` dependency at the same Open-Unleashed revision. For a probe:

1. Build the collision grid with `TrackGeometry::collision_grid`, using material flags as the surface source.
2. Build `Patch` entries from the grid and `Wall` entries from the EDG file.
3. Build a `TrackTree` with patches first and walls second, matching the engine's insertion order.
4. For point mode, evaluate the patch under the point and the nearest wall. For sweep mode, use the car-box corners and the same `from`/corner segment rules as `Vehicle::collide_walls`.
5. Report the patch height/flags, edge ID/material, on-road skip, push-target patch, and the resulting impulse/push outcome.

Rationale: reimplementing only the geometry checks would drift from the engine. The pinned code is already a dependency of `nfs-assets`, so the additional direct dependency is small.

Alternative considered: launch OpenUnleashed for every probe. That is too slow and requires isolated game data.

### Keep gameplay edits in the shared history

Each batch or route-level gameplay change is one undoable edit. Staging and in-place save reuse the existing transaction rules. For generated circuits, the gameplay resources are regenerated from the current document state.

## Risks / Trade-offs

- **Surface identifiers differ between engines** → use the known flags nibble and verify a textured circuit in both engines; do not invent named types.
- **Start-trigger token semantics are only partially known** → copy a stock trigger shape, test forward and backward starts, and fail validation if the start scene cannot resolve.
- **Custom racing lines may not match slice count after regeneration** → validate point count and closed-loop shape before applying; reject with the first bad index.
- **Probe is a model, not a race** → document the inputs (point, velocity, car box) and report the reason codes; never present it as proof that a full lap works.
- **EDG batch index stability** → batch replacement keeps record order and count; any future add/remove feature needs stable IDs and an explicit migration.
- **`nfs-physics` version drift** → pin the same Git revision as `nfs-assets`/`nfs-formats`.

## Migration Plan

Existing routes load with defaults. Existing EDG files remain valid because batch replacement preserves record count and all untouched bytes. Generated packages can be regenerated or staged again; no saved-profile migration is required. The new MCP tools are additive.
