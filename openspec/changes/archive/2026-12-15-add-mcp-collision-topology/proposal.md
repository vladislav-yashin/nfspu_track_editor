# Proposal

## Why

The current EDG editor overlays replacements on fixed source indices. Authors cannot fill a barrier gap or remove an unwanted wall.

## What Changes

- Expose `create_collision_edges` and `delete_collision_edges` through the local editor endpoint.
- Append or remove validated records atomically while retaining replacement semantics and staged byte fidelity.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — Append or remove validated records atomically while retaining replacement semantics and staged byte fidelity.
- `track-gameplay-editing` — Restrict the old prohibition to replacement and allow independent membership changes.

## Impact

The typed tools and integration tests in `src/mcp.rs` and the MCP reference change. `src/collision_edges.rs` uses a source vector and sparse edits. The existing gameplay specification expressly rejects additions and removals, so its prohibition must be scoped to replacement.
