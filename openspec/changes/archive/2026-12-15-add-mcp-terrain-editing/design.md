# Design

## Context

The viewport renders ground as meshes. `src/document_gameplay.rs` indexes physics primitives for surface assignments. Neither surface type nor a texture name establishes which visual vertices form a safe terrain boundary.

## Goals / Non-Goals

Allow imported decorative ground tiles identified by the caller. Include only proven independent static terrain layouts. Exclude road regeneration, gameplay height changes and automatic landscaping.

## Decisions

Use the mesh decoder and private assets from `add-mcp-mesh-editing`. Project candidate points into world space before editing Y and transform back using the placement inverse. Infer seam sets only from validated matching boundary edges. Reject ambiguous adjacency, unsupported transforms and protected neighbors. Never infer eligibility solely from absence in a collision query.

Apply one validated height per seam set, recalculate normals and bounds, then verify world-space results after encoding. A generic heightmap would lose overhangs and alter unrelated layers.

Use the shared command contract in `add-mcp-edit-history`. Validate before commit, skip unchanged state and publish only to staging. Guard against partial in-place saves while these pending changes exist. Preserve dirty state after staging.

## Risks / Trade-offs

Native layouts may couple visuals and physics. Require a positive independent visual fixture for each enabled layout and always test success on two imported tiles. Keep unknown native layouts read-only.
