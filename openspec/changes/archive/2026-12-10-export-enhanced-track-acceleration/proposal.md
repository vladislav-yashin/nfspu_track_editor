## Why

Authors need a per-package way to disable accelerated rendering for compatibility. Detailed custom tracks benefit from acceleration by default.

## What Changes

- Add a checked-by-default Accelerated rendering checkbox to the Enhanced export dialog.
- Accept an optional Boolean acceleration preference through MCP and carry it into the schema 1 manifest.
- Document loader compatibility when writing the new field.

## Capabilities

### New Capabilities

### Modified Capabilities

- `enhanced-track-package-export`: Export a package-specific acceleration preference.

## Impact

The Enhanced export dialog, export metadata, MCP request, staged manifest, and packaged installation instructions change. The loader owns runtime renderer selection.
