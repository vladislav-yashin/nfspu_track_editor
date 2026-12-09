# Proposal

## Why

An MCP client can list the track's objects, but the list does not identify the placement the user has selected. The client needs that placement's ID and current document revision to inspect it or address it with the existing object tools.

## What Changes

- Add `get_selected_object`, a read-only MCP tool that takes no arguments and returns `document_id`, `track_id`, `revision`, and `selected_object`.
- Return the selected SCN placement or CRP article in the same format as an entry in `list_objects`. Return `selected_object: null` when the editor has no active object selection.
- Document how clients can pass the returned object ID and revision to the existing object tools.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- Extend `editor-mcp` with a read-only query for the active selection in Objects mode.

## Impact

The change affects selection handling in `src/app.rs`, transient document state in `src/document.rs`, the tool router in `src/mcp.rs`, and the MCP usage section in `README.md`. It adds a tool to the existing local endpoint.
