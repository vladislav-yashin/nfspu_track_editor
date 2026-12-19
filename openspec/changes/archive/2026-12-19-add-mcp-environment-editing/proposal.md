# Proposal

## Why

Sky resources already survive export as a group. Clients need controlled edits to the sun, sky colours, fog and precipitation without replacing a whole resource or guessing offsets.

## What Changes

- Add `set_environment` for verified sky binary records.
- Support discovery of current values and editable keys, reversible patches and persistence in staged snapshots and eligible loader exports.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — Patch existing environment records through MCP. Preserve environment changes through staging and export.

## Impact

src/document.rs, src/mcp.rs, sky resource parsing and validation, staging and export tests, README. Requires the shared history contract in `add-mcp-edit-history` and the complete-group rule in `sky-package-export`.
