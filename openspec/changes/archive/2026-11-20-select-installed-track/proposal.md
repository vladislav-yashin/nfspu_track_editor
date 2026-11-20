## Why

The editor always opens Alps, even when the installation includes other editable tracks.

## What Changes

- Discover track bundles in the selected installation and let the user open and switch tracks.
- Use the active track's resources, identifier, and staging paths across the editor.
- Allow the command line to list or explicitly open and inspect installed tracks.

## Capabilities

### Modified Capabilities

- `track-scene-editing`: Discover and edit installed tracks by ID.
- `editor-mcp`: Report the active track ID after a track change.

## Impact

The import, desktop toolbar, CLI, document export paths, and MCP context use the selected track. Editing still operates on the camera scene, optional forward placements, and track geometry. Game installations remain read-only.
