# Design

## Context

`src/objects.rs` reads GEOM scale into a private vector outside `Transform`. The pinned `geom_scale` reads percentages at parameter indices 7–9 with X fallback. `created_geom` writes three percentages for version 5 and later. `Document::edit_object` already groups moves and rotations.

## Goals / Non-Goals

Support existing and newly placed SCN props. Exclude generic CRP world transforms and alignment to sloped normals.

## Decisions

Move scale into the reversible transform and retain original GEOM parameter spans. Patch only changed tokens. Check the actual record layout, percent conversion and reparse before accepting a scale. Baking into vertices would change shared assets.

Clone the placement basis and live group membership under new IDs with shared asset references. Retain tombstones for redo. For snapping, reuse the collision grid behind `src/collision_probe.rs`, enumerating downward hits at the pivot and resolving height ties by source ID. Compute bounds from transformed vertices across the group. A pivot-only offset can bury an imported prop.

Accept a snap only when finite `f32` placements can represent one rigid vertical group translation and a stable repeated contact. Validate the proposed placements before commit by recomputing the resulting group bounds and contact, including group-member separation and pivot-relative offsets. Reject overflow, lost offsets, member divergence, or a result that would move again on an immediate resnap as an unsupported numerical configuration without changing history. Never pin one member independently of its group or admit a surface above the pivot to compensate for rounding.

Use the shared command contract in `add-mcp-edit-history`. Validate before commit, skip unchanged state and publish only to staging. Guard against partial in-place saves while these pending changes exist. Preserve dirty state after staging.

## Risks / Trade-offs

Nonuniform scale can distort lighting and picking. Use inverse-transpose normals, refresh bounds and check a rotated fixture. A single contact sample does not fit every slope. Return the sampled height.
