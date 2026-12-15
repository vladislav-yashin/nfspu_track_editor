# Design

## Context

`src/crp_export.rs` can append static assets and reparse primitives. `Document` holds imported assets by shared reference. Render indices can duplicate source positions along UV seams.

## Goals / Non-Goals

Edit a static imported SCN placement, including one part of a split model. Exclude physics articles and arbitrary unknown CRP layouts.

## Decisions

Keep revision-scoped source IDs through decoding and map corners independently to positions and UVs. Share field names with `get_track_geometry` and distinguish asset-local metres from world coordinates. Apply distinct targets against one snapshot. Recompute normals, bounds and derived render buffers after topology checks.

Use a private asset on first effective write and retarget only the addressed placement. Reuse its logical identity for subsequent edits with immutable versions in history. Directly overwriting a library asset would alter other placements. Pack triangles into representable primitives and preflight table growth, tag allocation and round-trip decoding.

Use the shared command contract in `add-mcp-edit-history`. Validate before commit, skip unchanged state and publish only to staging. Guard against partial in-place saves while these pending changes exist. Preserve dirty state after staging.

## Risks / Trade-offs

Index changes invalidate outstanding addresses. Require fresh inspection after a revision change. Cap page and delta counts and aggregate decoded bytes before allocating. Verify an imported fixture with split UVs.
