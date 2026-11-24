## Why

Track authors can see installed textures on scene objects, but cannot replace a shared image from the editor or through MCP. Replacing the source image lets authors update every surface that uses it in one edit.

## What Changes

- Show the replaceable textures used by a selected object and accept a PNG with the original texture dimensions.
- Preview the replacement on every surface using the same track texture entry. Include replacements in the shared Undo and Redo history.
- Let MCP clients discover an object's textures and submit replacement PNG data against the active document revision.
- Export the resulting track FSH to a separate staging directory under its original relative path.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing` gains shared texture inspection, replacement, preview, and staged export.
- `editor-mcp` gains texture discovery and revision-checked replacement.

## Impact

The change touches track loading, the object inspector, viewport texture uploads, document history, FSH serialization, and the local MCP API. It adds PNG decoding and Base64 handling for texture input.
