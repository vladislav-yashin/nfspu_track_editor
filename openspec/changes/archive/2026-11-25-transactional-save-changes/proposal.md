# Proposal

## Why

A static model import currently becomes usable only through `Stage track…`; `Save changes` deliberately excludes imported assets, so authors must choose between saving independent edits in place and exporting a complete snapshot. In-place saving also writes each resource independently, so a failure after one replacement can leave a track with a CRP that references a missing FSH entry or SCN placement.

## What Changes

- `Save changes` writes camera, forward scene, CRP, and FSH changes, including imported library assets, their textures, and their placements, as one transaction.
- A save prepares and validates every changed resource first, rejects conflicts before writing anything, and publishes all changed files or none.
- Interrupted saves are recoverable: the editor keeps a transaction journal and backups and restores the previous complete resource set before opening the track.
- Successful saving records the imported state as saved, so the editor no longer reports imported objects as pending and no longer requires staging to keep them.
- `Stage track…` remains available before and after saving as an explicit snapshot for isolated verification; staging does not mark in-place changes as saved.
- Documentation, status messages, and tests describe the transactional save and the remaining staging workflow.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `track-scene-editing`: in-place saving now includes imported assets and is all-or-nothing; failure handling and the relationship between saving and staging change accordingly.

## Impact

The change affects `src/document.rs` save state and reporting, the resource writers and import state, a new file-transaction and recovery path, the editor header actions in `src/app.rs`, README guidance, and document/MCP tests. No new external dependencies are expected.
