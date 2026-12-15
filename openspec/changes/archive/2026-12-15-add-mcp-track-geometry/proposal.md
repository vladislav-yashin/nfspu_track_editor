# Proposal

## Why

The surface map identifies materials but cannot reconstruct a banked road or address mesh elements. Clients need coherent geometry across many responses.

## What Changes

- Expose `get_track_geometry` through the local editor endpoint.
- Read all track vertices, polygons and route slices in bounded pages with source and completeness diagnostics.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — Read all track vertices, polygons and route slices in bounded pages with source and completeness diagnostics.

## Impact

The typed tools and integration tests in `src/mcp.rs` and the MCP reference change. `Circuit::slices` resolves authored road edges or a centerline with width. Installed tracks can expose CRP simulation data without a route marker. The pinned track decoder counts skipped primitives.
