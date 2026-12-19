# Proposal

## Why

Creating a new package for every route adjustment loses the active editing context. A changed route must keep its identity and every compatible authored edit.

## What Changes

- Expose `update_circuit` through the local editor endpoint.
- Replace a generated route and rebuild all dependent road and gameplay data as one undoable change.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — Replace a generated route and rebuild all dependent road and gameplay data as one undoable change.
- `playable-circuit-creation` — Stage regenerated roads with consistent dependencies.

## Impact

The typed tools and integration tests in `src/mcp.rs` and the MCP reference change. `Circuit::slices` already validates both input shapes. `document_gameplay::route_geometry` currently rotates existing slices and patches surfaces, which cannot rebuild a resized ribbon.
