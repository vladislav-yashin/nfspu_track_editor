# Proposal

## Why

Selecting and transforming scene objects currently means finding them in a list or clicking near their pivot, then typing coordinates in the inspector. Track authors need direct viewport editing, and those mouse gestures must not change an object by accident.

## What Changes

- Pick the object whose rendered mesh is clicked in the viewport, not only a pivot marker, and keep the objects list and viewport selection in sync.
- Add a viewport gizmo for the selected object with a Move/Rotate mode switch. Move uses three world-axis arrow handles; Rotate uses three world-axis ring handles.
- Commit one undoable object edit per completed drag, preview the transform during the drag, and discard the drag on Escape or interruption.
- Add a viewport delete handle that opens a confirmation dialog naming the object. Cancel leaves the document unchanged.
- Guard mouse editing: edits start only from explicit handles, require a short drag threshold, ignore navigation buttons, and leave the inspector's field-based editing available.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing`: adds viewport mesh selection, mouse transform handles, and confirmation-based deletion with safeguards against accidental edits.

## Impact

The change affects the viewport picking and gizmo rendering, editor interaction state, object preview painting, and the Objects inspector. Document history, MCP tools, and staged exports keep their current formats and semantics.
