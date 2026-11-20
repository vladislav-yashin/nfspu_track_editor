# Proposal

## Why

The Alps preview uses a small palette of shaded colors, which makes it harder to recognize road features and landmarks while placing replay cameras. The viewport should use the textures from the selected PC installation.

## What Changes

- Render Alps with its original surface textures by default when opening an installation, including textured world geometry and placed scenery.
- Keep the track and cameras usable when a material's texture reference cannot be resolved within the loaded resources. Shade affected surfaces and identify unresolved references in the editor.
- Scope the change to the current Alps viewport. Continue reading all game assets from the selected installation in place.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing` gains requirements for displaying installed Alps textures and handling unavailable texture resources.

## Impact

Track import will carry material and texture data to the OpenGL viewport. The viewport will use that data for drawing and release its texture resources alongside the existing preview buffers. Camera operations continue through the existing UI and MCP entry points.
