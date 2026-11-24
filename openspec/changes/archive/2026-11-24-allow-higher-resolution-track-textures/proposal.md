# Proposal

## Why

Track texture replacement currently requires exactly the original dimensions. Artists need to import higher-resolution versions of existing textures while preserving their proportions and mapping.

## What Changes

- Accept PNGs at the original size or larger with the same aspect ratio in the object inspector and through MCP.
- Report current image dimensions in previews and MCP texture state, with original dimensions available in MCP.
- Preserve replacement dimensions and regenerated mipmaps when saving or exporting the track FSH.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `track-scene-editing` accepts proportional enlargements and persists them at their imported size.
- `editor-mcp` accepts the same inputs and reports current and original dimensions.

## Impact

The shared texture importer, object inspector, MCP texture tools, and FSH writer are affected. Existing MCP requests retain their shape. The response fields `width` and `height` reflect the current image, and `original_width` and `original_height` expose the loaded dimensions.
