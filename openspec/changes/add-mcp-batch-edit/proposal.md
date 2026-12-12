# Proposal

## Why

Separate requests expose intermediate edits and leave a partially changed track when a later operation fails. Reversing a single intention can take many Undo steps.

## What Changes

- Add `batch_edit` for ordered heterogeneous in-memory operations with one revision check, one commit and indexed diagnostics.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — Commit heterogeneous MCP edits atomically.

## Impact

Depends on `add-mcp-edit-history`. Touches `src/document.rs`, `src/document_gameplay.rs`, `src/mcp.rs`, UI invalidation and MCP documentation.
