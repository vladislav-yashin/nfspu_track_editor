# Proposal

## Why

`src/validation.rs` models the engine grid including the 0.5 m lift. The pinned OpenUnleashed `race::grid_slot` derives positions from slices and grid rules. Adjusting the start alone cannot establish independently editable slots.

## What Changes

- Expose `set_spawn_positions` through the local editor endpoint.
- Allow generated circuits to replace starting grid slots only after in-game evidence confirms runtime support.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — Allow generated circuits to replace starting grid slots only after in-game evidence confirms runtime support.

## Impact

The typed tools and integration tests in `src/mcp.rs` and the MCP reference change. Gameplay preparation, grid validation and staging would need a verified slot representation.
