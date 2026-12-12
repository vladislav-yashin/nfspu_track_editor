# Design

## Context

`src/objects.rs` reads GEOM scale into a private vector outside `Transform`. The pinned `geom_scale` reads percentages at parameter indices 7–9 with X fallback. `created_geom` writes three percentages for version 5 and later. `Document::edit_object` already groups moves and rotations.

## Goals / Non-Goals

Support existing and newly placed SCN props. Exclude generic CRP world transforms and alignment to sloped normals.

## Decisions

Move scale into the reversible transform and retain original GEOM parameter spans. Patch only changed tokens. Check the actual record layout, percent conversion and reparse before accepting a scale. Baking into vertices would change shared assets.

Clone the placement basis and live group membership under new IDs with shared asset references. Retain tombstones for redo. For snapping, use the same collision geometry as `src/collision_probe.rs`, excluding the moving group's own scene triangles. Collect triangles whose XZ bounding boxes intersect the local query window extending 20 metres from the target pivot along each horizontal axis. Then filter for triangles that cover the pivot in XZ before selecting the ground hit. Resolve height ties by source ID. The target X and Z must each be within ±100,000 metres. Compute bounds from transformed vertices across the group. A pivot-only offset can bury an imported prop.

Accept a snap only when member pivots, contact heights, drawable lower bounds and proposed placements all have absolute Y coordinates of at most 256 metres and finite `f32` arithmetic can represent one rigid vertical group translation with a stable repeated contact. Reject any out-of-range value as an unsupported numerical configuration before mutation. Within that range, validate both each member's realized displacement and every pairwise member-Y separation; either check failing rejects the entire edit. Recompute the resulting group bounds and contact before commit, including pivot-relative offsets. A resting or proposed bottom must lie in the one-sided interval from the contact height through contact plus the unchanged epsilon; a bottom below the contact is never reported unchanged. Reject overflow, lost offsets, member divergence, buried geometry, or a result that would move again on an immediate resnap without changing history. Never pin one member independently of its group or admit a surface above the pivot to compensate for rounding.

Use the shared command contract in `add-mcp-edit-history`. Validate before commit, skip unchanged state and publish only to staging. Guard against partial in-place saves while these pending changes exist. Preserve dirty state after staging.

## Risks / Trade-offs

Nonuniform scale can distort lighting and picking. Use inverse-transpose normals, refresh bounds and check a rotated fixture. A single contact sample does not fit every slope. Return the sampled height.
