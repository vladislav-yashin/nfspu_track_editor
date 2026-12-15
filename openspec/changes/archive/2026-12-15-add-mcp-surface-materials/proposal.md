# Proposal

## Why

Replacing a shared texture changes every consumer. Authors need to change one binding or correct a UV seam locally.

## What Changes

- Expose `assign_texture` for an object or triangle and `edit_uv` for individual corners.
- Preserve texture pixels, material properties and other instances.
- Validate pending changes by staging outside the source installation.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` gains local material binding and UV editing.

## Impact

Uses `add-mcp-mesh-editing` and `add-mcp-edit-history`. Extends CRP primitive packing, texture discovery and rendering.
