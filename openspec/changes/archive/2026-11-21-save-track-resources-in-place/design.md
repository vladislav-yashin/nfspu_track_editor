# Design

## Context

The document already holds the installation root, game-relative resource paths, original bytes, and current camera and object state. The existing format writers produce complete files, and the staging code publishes a file through a temporary sibling.

## Goals / Non-Goals

Keep resource serialization and UI/MCP history shared. Keep per-file saves independently retryable. A transaction spanning multiple files and automatic backups are outside this change.

## Decisions

- Use the loaded document's installation root as the destination. The track picker can browse a different installation while the current document stays open. Validate that existing destinations resolve under the document's installation.
- Keep the imported data as the serializer input. Retain the last successful save's editable state and bytes per resource, using the loaded state and bytes initially. Compare state by resource, since undo history can contain saved edits or return to a previously saved state. Defer serialization until save.
- Reuse the format writers and temporary-file replacement. Check on-disk contents against the expected bytes, prepare changed resources, and publish complete replacements. Update the saved state for each published file and report saved paths and failures when the batch is partially successful.
- Use unsaved changes to decide whether to confirm track replacement. Keep Undo and Redo in memory so reverting a saved edit can itself be saved.

## Risks / Trade-offs

- Saving overwrites installed track resources. Document the destination and use isolated game data for replay verification.
- Failure during publication can leave a subset of resources saved. Show the outcome and preserve the unsaved state so the next attempt can write the remaining files.
- Another process can modify game data. Detect changes observed before replacement and surface the affected path.

## Migration Plan

Use Save changes in the toolbar. For replay verification, open the isolated copy in both the editor and OpenUnleashed and save the candidate through the editor. Restore the baseline resource using the matched replay procedure.
