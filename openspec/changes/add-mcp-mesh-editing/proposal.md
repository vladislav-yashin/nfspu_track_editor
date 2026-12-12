# Proposal

## Why

Clients can import geometry but cannot inspect and correct individual vertices and triangles of a placed visual.

## What Changes

- Add a paged inspection mode and bounded vertex and triangle operations to `edit_mesh`.
- Isolate edits to one placement with a private CRP asset and preserve unrelated geometry.
- Validate pending changes by staging outside the source installation.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` gains mesh inspection, topology changes and staged verification.

## Impact

Static object imports, CRP serialization, placement references and rendering. Requires `add-mcp-edit-history`. Supplies addresses for terrain and material tools.
