# Proposal

## Why

Track authors can move visible scenery while the corresponding wall collision stays at its original position. The editor needs to show the actual track edges and let authors adjust the existing records.

## What Changes

- Add a collision-edge overlay with selection and an inspector for the ordered endpoints and wall material of each existing edge.
- Make endpoint and material changes undoable and export the current edge resource through **Stage track…** outside the source installation.
- Preserve the original EDG header, record order, and bytes outside edited fields. Show diagnostics for legacy records that the physics loader drops or adjusts.

The scope is existing EDG records. Creating or deleting records, generating EDG files, editing road surfaces, and authoring object collision shapes are follow-up capabilities.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing` gains inspection, editing, undo, and staged export of track collision edges.

## Impact

Track discovery and loading, document history, viewport and inspector controls, and staged snapshot assembly. The change reuses the pinned EDG reader and wall-loading rules.
