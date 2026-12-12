# Proposal

## Why

The editor writes directional start triggers. The pinned OpenUnleashed `nfs-game` skill module reads skill-test checkpoints. Neither establishes that normal circuit races consume an ordered gate list.

## What Changes

- Expose `set_checkpoints` through the local editor endpoint.
- Allow generated circuits to replace ordered checkpoint gates only after in-game evidence confirms runtime support.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — Allow generated circuits to replace ordered checkpoint gates only after in-game evidence confirms runtime support.

## Impact

The typed tools and integration tests in `src/mcp.rs` and the MCP reference change. Gameplay preparation, start scenes, package validation and staging would need a verified gate representation.
