# Proposal

## Why

A client can move a camera or replace collision records but must ask someone at the keyboard to reverse the edit. The latest edit may also have come from the UI.

## What Changes

- Expose `undo` and `redo` for one shared history entry and report availability in `get_editor_context`. Keep existing edit requests compatible.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — Traverse one shared history entry through MCP.

## Impact

`src/document.rs`, `src/app.rs`, `src/mcp.rs`, endpoint tests and the MCP reference in `README.md`. No file format or save changes.
