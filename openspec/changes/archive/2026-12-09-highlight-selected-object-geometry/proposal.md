# Proposal

## Why

The object list and transform gizmo identify the active placement, but a pivot alone does not show which surfaces belong to it. This makes it difficult to confirm a selection among overlapping objects or repeated placements of the same mesh.

## What Changes

- Tint the visible surfaces of the selected object in the main 3D viewport while Objects mode is active.
- Follow selection from the list or viewport and the live transform during manipulation. Preserve texture detail, cutouts and depth occlusion.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing` gains a visual selection cue on the rendered geometry of the active placement.

## Impact

The change affects scene draw submission in `src/app.rs` and material shading in `src/viewport.rs`. Selection feedback is transient editor state. Existing document formats, export paths and MCP interfaces require no changes.
