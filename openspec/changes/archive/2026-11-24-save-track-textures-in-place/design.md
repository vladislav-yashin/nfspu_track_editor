# Design

## Context

`Document::export_textures` serializes the current replacements against the original FSH captured at import. The document tracks the last staged texture state. `Document::save_changes` tracks the last installed bytes and editor state for the camera scene, forward scene, and CRP, and reports successes and failures by resource.

## Goals / Non-Goals

Include the active FSH in the existing Save changes action and retain the staging action. The editor writes to the active installation only on an explicit Save changes action.

## Decisions

### Reuse FSH serialization and per-file publication

Serialize the current replacements with `fsh_export::write` and use the existing atomic per-file replacement and conflict handling. Compare bytes on disk with the last successful FSH save, using the loaded archive on the first save. Always serialize from the loaded archive so an Undo can restore the loaded bytes even after several saves. Report FSH results through the existing save report.

### Track installed and staged state independently

Record the installed replacement map and bytes only after a successful FSH write. Use this map for Save changes availability and the switch-track prompt. Use the staging map for Export textures availability. This lets a user save a staged version in place or export an installed version after saving it.

## Risks / Trade-offs

- Another application can change the active FSH while the editor is open. Use the same byte comparison and retry behavior as the other resources.
- Run write verification on an isolated copy of the game data. Compare the saved archive against the installed baseline and reopen the edited track.
- The texture staging requirement originates in `replace-shared-track-textures`. Sync that change before syncing this delta.
