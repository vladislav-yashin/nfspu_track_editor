# Proposal

## Why

The viewport renders ground around a track, but clients cannot reshape it independently of the generated road.

## What Changes

- Add `edit_terrain` inspection and height edits for explicitly selected visual terrain.
- Preserve seams and protect physics, road and ambiguous geometry.
- Validate pending changes by staging outside the source installation.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` gains terrain selection, height changes and boundary protection.

## Impact

Uses `add-mcp-mesh-editing` and `add-mcp-edit-history`. Extends visual mesh indexing, CRP export and viewport invalidation.
