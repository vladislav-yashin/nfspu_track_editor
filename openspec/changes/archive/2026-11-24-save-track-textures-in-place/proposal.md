## Why

Texture edits currently require a separate export and file copy before the active game installation can use them. Track authors need the same save action for textures and scene edits.

## What Changes

- Include the active track FSH in **Save changes** whenever its textures differ from the last installed state.
- Save texture edits from the inspector and MCP to the original FSH path with the existing file conflict and failure handling.
- Keep the staging export available for creating independent snapshots.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing` includes texture archives in the existing in-place save workflow.

## Impact

This change builds on `replace-shared-track-textures` and affects document save state, the desktop save controls, and the README. Texture serialization and the MCP tools are reused.
