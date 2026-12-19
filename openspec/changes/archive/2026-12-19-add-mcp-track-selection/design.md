# Design

## Context

`Installation::discover` sorts stock and schema 1 IDs and filters conflicts. `Editor::open_track` builds a GL preview and resets drafts, while MCP holds a shared document. `Track::load` calls `file_transaction::recover`, which can change source files. `open_circuit` already queues a pending open with a one-shot reply for the UI thread.

## Goals / Non-Goals

Reuse desktop discovery, preview preparation and state reset. Exclude installation selection, unattended discarding, in-place recovery and opening arbitrary paths.

## Decisions

- Generalize the existing pending-open request and reply channel so installed and staged opens cannot race. Snapshot installation identity and candidate mappings for the list response. Bind an opaque catalogue token to that snapshot and invalidate it on changes. Use case-insensitive lookup against discovered IDs only.
- Carry the token and either a document UUID with expected revision or an explicit empty expectation. Reject pending dialogs, drafts and unsaved data. Recheck before swapping. Do not hold the document lock while waiting for the UI thread. Cancel unclaimed work on disconnect or timeout.
- Factor a read-only load mode that reports pending recovery without running the recovery writer. Prepare the replacement and GL resources first. Commit the document, viewport and selection together, returning fresh editor context. Keep desktop confirmation and recovery behavior unchanged.

- Compare inspector text with its initial values so selecting an item alone does not block a switch. Publish the prepared counts only after the final commit checks succeed.

## Risks / Trade-offs

Slow reads may block rendering. Separate decoding from GL upload where practical and discard stale candidates. The UI command bridge can be shared with screenshot work, but the two proposals need no tool-level dependency.
