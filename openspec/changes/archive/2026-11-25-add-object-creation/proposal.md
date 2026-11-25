# Proposal

## Why

Track authors can currently move, rotate, and delete existing scenery, but they cannot add replicas or place unused props from the track's library. Creating placements from the same library assets keeps the editor useful for building or adjusting a scene without editing binary track resources by hand.

## What Changes

- Add SCN placements to the active forward scene from any drawable asset in the track's CRP library.
- Let the user choose an asset by name or source tag, inspect the selected mesh in an auto-rotating preview, set the initial position and rotation, and create the object at native scale.
- Start from the selected object's transform when one is selected, otherwise from the current view target.
- Record creation as one entry in the shared undo history; Undo removes the placement and Redo restores it with the same ID and transform.
- Save created placements as new GEOM records in the forward scene while preserving existing bytes, line endings, and unrelated records.
- Expose the placeable assets and a revision-checked creation operation through the local MCP endpoint.
- Keep object creation unavailable with a diagnostic when the track has no forward scene or no drawable library assets.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing`: adds creation of forward scene placements from the track library, including history, viewport rendering, and save behavior.
- `editor-mcp`: adds discovery of placeable track assets and revision-checked object creation.

## Impact

The change affects library asset discovery, object state and history, forward scene export, viewport mesh loading, the Objects workspace and its dialogs, the MCP tool set, tests, and the README. It does not add new dependencies and does not create new CRP articles or import external meshes.
