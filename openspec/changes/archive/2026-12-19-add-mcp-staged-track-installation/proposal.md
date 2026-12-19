# Proposal

## Why

The editor exports a Track Loader ZIP, but clients cannot verify a reversible installation in isolation. An unrestricted filesystem extractor or deletion tool would put existing tracks at risk.

## What Changes

- Add `install_track_package` and `uninstall_track_package` for editor-managed staging only.
- Verify schema 1 archives and record ownership.
- Reject collisions, foreign files and modified installations.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` — Install a Track Loader archive into managed staging via MCP. Remove only intact managed packages via MCP.

## Impact

New package lifecycle service, src/enhanced_export.rs, src/track_loader.rs, src/validation.rs, src/mcp.rs, local settings, archive and digest dependencies, README. Follows `export-installed-track-loader-packages` and the sky and racing-line export deltas.
