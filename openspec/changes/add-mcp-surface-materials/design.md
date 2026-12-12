# Design

## Context

`replace_track_texture` affects all users of an FSH entry. CRP primitives reference one material and carry separate UV indices. The existing surface writer changes physics flags.

## Goals / Non-Goals

Keep assignments local to a static visual placement, including one selected member of a split group. Exclude pixel replacement, physics surfaces and UV generation.

## Decisions

Use the mesh change's private asset and address map. Resolve the name against the current FSH catalog including pending imports. Copy the original material with only its texture reference changed, reusing identical records where possible. Split primitive runs around a selected face without changing winding or draw order. A global material change would leak to other users.

Resolve corners in the same order as mesh inspection. Split shared UV indices on demand, leaving position and normal indices intact. Repack under existing import limits and refresh texture discovery, preview and draw bindings.

Use the shared command contract in `add-mcp-edit-history`. Validate before commit, skip unchanged state and publish only to staging. Guard against partial in-place saves while these pending changes exist. Preserve dirty state after staging.

## Risks / Trade-offs

Primitive splitting can exhaust tables. Preflight part, material and UV budgets and verify serialized references on reopen. Test alpha-mask and repeat profiles separately.
