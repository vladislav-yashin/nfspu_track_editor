# Proposal

## Why

The desktop already discovers installed tracks. MCP clients currently need the user to switch the active document, which interrupts inspection across tracks.

## What Changes

- Expose `list_tracks` and `open_track` for the selected installation.
- Keep document replacement on the UI thread, require a clean active session and leave the installation unchanged.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — List the selected installation through MCP. Switch the active track through MCP.

## Impact

src/app.rs, src/import.rs, src/mcp.rs, file transaction checks and MCP documentation. Uses the discovery rules of `integrate-track-loader`.
