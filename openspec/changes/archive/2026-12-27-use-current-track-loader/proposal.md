## Why

The sibling loader project now ships nfs5_track_loader.asi. The editor searches for an obsolete filename and builds without the available plugin.

## What Changes

- Embed the current ASI from the sibling distribution or an explicit build path.
- **BREAKING** Use only nfs5_track_loader.asi for detection, installation, and user-facing requirements. Do not migrate existing files.

## Capabilities

### Modified Capabilities

- `playable-circuit-creation` uses the current loader filename.
- `enhanced-track-package-export` identifies the same external prerequisite.

## Impact

Build script, desktop installation, MCP requirements, package instructions and guides. The game installation is never used as a build input.
