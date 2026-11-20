# Proposal

## Why

Track authors need to reposition, rotate, and remove scenery in the loaded scene through the editor and its MCP endpoint.

## What Changes

- Select existing GEOM placements and drawable CRP articles in Alps and edit their position, rotation, or presence.
- Discover and edit both object types through the local MCP server using document and revision checks.
- Undo and redo object edits alongside camera edits, and export the forward scene and track geometry to a staging folder.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing` adds editing and staged export for scene placements and track articles.
- `editor-mcp` adds typed tools to enumerate and edit scene placements and track articles.

## Impact

The change affects scene import and export, editor history, the viewport and inspector, and MCP tools. The active scene is the forward Alps scene. The editor exports modified geometry as a game-relative CRP file.
