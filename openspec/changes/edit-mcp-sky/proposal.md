## Why

The enhanced package writer can ship a complete sky group, but MCP cannot inspect or replace it. Editing installation files by hand loses undo, risks partial groups and mutates source data.

## What Changes

- Add read-only sky inspection and a revision-guarded edit for complete local triples or discovered donor tracks, clearing and resetting the active document.
- Snapshot accepted bytes and publish them through the existing staging and Track Loader ZIP paths.
- Build an optional dry static native sky from RGB colours and a local horizon atlas.
- Do not change the converter, gameplay environment, installation, or manifest schema.

## Impact

- Affected specs: mcp-track-sky
- Affected code: MCP, document history, staged export, enhanced package resource mapping.
