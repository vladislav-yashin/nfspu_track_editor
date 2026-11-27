# Proposal

## Why

Large track and scenery GLBs, such as the Brands Hatch model, exceed the editor's current import limits and have to be split by hand before an agent can use them. The MCP surface also accepts only Base64 data, the preview omits triangle and bounds data, and imported materials discard alpha, which makes large visual imports slow, opaque, and hard to plan.

## What Changes

- Add local-path inspection and import operations for MCP, while keeping the existing Base64 operations compatible. Path reads SHALL be bounded and reported before decoding.
- Report the source coordinate system, baked node transforms, pivot, scene bounds, vertex/triangle/part counts, material and alpha modes, and the proposed split plan before import.
- Automatically partition a model that exceeds a per-asset budget into multiple import groups. Each group SHALL share the same placement transform, texture assignments, and undo step, so the visual result remains one model.
- Allocate each embedded image once per import operation and reuse the FSH name across split groups. Preserve UV set 0, base-color bindings, clamp/repeat addressing, and image alpha.
- Support alpha-mask (cutout) materials for imported visuals. Report alpha-blend materials as unsupported in this change instead of silently making them opaque.
- Raise the local import limits with an explicit memory budget; keep the existing lower Base64 limits.
- Keep the architectural boundary that GLB data is visual only. Physical road, barriers, and routing continue to come from the route JSON and circuit generator.
- **BREAKING**: none; existing Base64 tools and their request shapes remain accepted.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `track-scene-editing`: static model inspection, import, undo, and staging SHALL support path-based large models, automatic splitting, bounds/triangle reporting, and alpha-mask materials.
- `editor-mcp`: the MCP endpoint SHALL expose path-based GLB inspection and import with split previews and grouped undo, while keeping the Base64 operations.

## Impact

- `src/object_import.rs`: file limits, path reads, alpha decoding, model partitioning, shared texture assignment.
- `src/mcp.rs`: new request fields/tools, response metadata, body and path limits.
- `src/document.rs`: grouped import edit, shared texture names, one undo step.
- `src/crp_export.rs` and `src/textures.rs`: multiple articles/assets per import, alpha-mask material templates, FSH allocation.
- `src/app.rs`: preview fields and grouped placement presentation if the UI uses the same import path.
- Tests for path import, split budgets, shared images, alpha masks, grouped undo, and staged reopen.
- Documentation in `README.md` for the new MCP tools and import limits.
