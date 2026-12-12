# Proposal

## Why

Library tags and texture names make it difficult to choose a model or verify an image replacement before placing more objects.

## What Changes

- Add `get_asset_preview` for an isolated model view or current texture pixels using existing document identifiers.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — Preview models and textures through MCP.

## Impact

Reuse the image response and render dispatch from `add-mcp-viewport-screenshot`. Touches `src/mcp.rs`, `src/app.rs`, `src/viewport.rs`, `src/document.rs`, `src/textures.rs`, tests and `README.md`.
