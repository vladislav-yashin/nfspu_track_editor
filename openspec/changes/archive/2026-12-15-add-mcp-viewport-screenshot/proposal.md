# Proposal

## Why

Object coordinates alone cannot show whether a placement is visible or a selected feature is obscured. A client needs a view tied to a known editor revision.

## What Changes

- Add `get_viewport_screenshot` for a fresh PNG of the active 3D viewport with scene overlays and revision metadata.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — Capture the live editor viewport through MCP.

## Impact

`src/mcp.rs`, `src/app.rs`, `src/viewport.rs`, PNG encoding, renderer and endpoint tests, `README.md`. Reuse the existing loopback endpoint and `png` dependency.
