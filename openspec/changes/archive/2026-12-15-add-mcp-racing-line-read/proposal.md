# Proposal

## Why

The setter reports a count, leaving clients unable to inspect or reuse the actual line before changing it.

## What Changes

- Expose `get_racing_line` through the local editor endpoint.
- Read the effective forward or backward line with explicit point order, source and dimensionality.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — Read the effective forward or backward line with explicit point order, source and dimensionality.

## Impact

The typed tools and integration tests in `src/mcp.rs` and the MCP reference change. `prepare_line` serializes XZ pairs in start-rotated order for both directions. `set_racing_line` accepts original route order. The installed package export work adds directional LSP resource roles.
