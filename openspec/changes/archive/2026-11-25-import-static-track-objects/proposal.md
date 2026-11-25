# Proposal

## Why

Track authors can place stock library assets but cannot bring their own geometry into a playable track. Importing a self-contained model would let users and MCP clients add custom scenery through the same editing workflow.

## What Changes

- Verify on isolated Alps game data that OpenUnleashed loads a newly authored library article, resolves its material and texture, and treats the imported prop as decorative scenery.
- Import a self-contained glTF 2.0 binary file as one reusable static library asset and place its first instance in the active forward scene.
- Preview geometry and material conversion in the Objects panel and expose equivalent inspection and import through MCP. Record the asset, its textures, and its first placement as one undoable edit.
- Support opaque base color and embedded PNG or JPEG textures. Allow explicit reuse of a track texture for a material and create separate FSH entries for new images. Evaluate alpha cutouts during the compatibility check.
- Export the updated CRP, FSH, and forward SCN as one staged track snapshot outside the source installation.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing` gains external model inspection, import, placement, and staged track export.
- `editor-mcp` gains typed model inspection and revision-checked import using the editor's conversion and history.

## Impact

The change affects model decoding, the track library and texture catalog, the document and its history, the Objects workspace, the local MCP tools, and writers for CRP, FSH, and SCN. Verification uses an isolated game-data copy and a matched replay.
