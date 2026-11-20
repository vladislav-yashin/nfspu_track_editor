## Context

The installed resources share a filename stem. The existing asset loader accepts that stem and requires CRP, FSH, ENV, and MAP files. The editor additionally requires a camera scene.

## Goals / Non-Goals

Discover and open any installed bundle supported by the existing loader. Continue editing forward placements where present. Reverse and stage-specific scene editing are outside this change.

## Decisions

- Match required files by case-insensitive name and show sorted track IDs. Defer parsing and validation to opening the selected track.
- Keep the installation catalog available in the toolbar. Require an explicit Open track action and confirm replacement when the document has applied edits.
- Replace the active document only after import and viewport preparation succeed. Give the replacement a fresh document ID and history.
- Store the track ID and game-relative filenames in the document. Stage each export using its source filename.
- Keep the installation argument in both CLI modes. With no track ID, show the picker in desktop mode and list available IDs in inspect mode.

## Risks / Trade-offs

Discovery checks file presence. An installed bundle can still fail validation when opened, in which case the current document stays active.
