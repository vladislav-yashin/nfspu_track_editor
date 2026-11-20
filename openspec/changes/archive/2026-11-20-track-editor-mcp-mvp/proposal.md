# Track Editor with MCP

## Why

Track authors need to inspect and edit Porsche Unleashed scenes visually and let an agent act on the same selection. A camera edit on a locally installed track can prove the full workflow from import to an in-game check.

## What Changes

- Add a local 3D editor that opens Alps from a user-selected PC installation, displays its track and camera markers, and lets the user select a camera and change its position.
- Add an embedded MCP server that exposes the active document and selection and can update the selected camera through the same validation and history as manual edits.
- Export the modified camera scene to a separate staging folder and verify it in OpenUnleashed using isolated game data.
- Document setup, the manual and MCP workflows, and the export check in English. Resolve installation paths at runtime and keep local settings and game data out of version control.
- Defer road geometry, textures, trigger editing, camera orientation, and authoring new tracks.

## Capabilities

### New Capabilities

- `track-scene-editing` covers loading a track, inspecting and editing its camera positions, undo and redo, and exporting a camera scene.
- `editor-mcp` covers reading the active editor context and applying revision-checked camera edits through an embedded MCP server.

### Modified Capabilities

## Impact

The change introduces a desktop editor, track import and scene export components, and a local MCP endpoint. The PC game installation supplies source data. Open-Unleashed provides a reference for track decoding and rendering, and the Wasm-Unleashed workflows inform export verification.
