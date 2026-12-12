# Design

## Context

`Document::undo` and `redo` move an `Edit` between stacks and increment the revision. The toolbar also clears drafts, drag state and delete confirmation. The existing MCP context has no history controls.

## Goals / Non-Goals

Keep UI and MCP in sync across every existing edit variant. Exclude history jumps, private per-client stacks and persistence.

## Decisions

Route one typed request through the UI update loop using the pending-open reply pattern. Check document identity and revision at execution under the same lock as the transition. Share the toolbar cleanup path on success and repaint. Direct worker access alone would leave pending UI actions targeting obsolete state.

For all dependent mutation tools, validate `document_id` and `expected_revision` at publication, prepare all fallible work before commit and capture a reversible edit. Return the resulting revision and changed flag. A rejected or unchanged command preserves stacks, selection, dirty state and revision. A changed command creates one undo entry, increments once, clears redo and invalidates affected view caches. Keep filesystem publication outside history.

Use the existing stack methods and expose `can_undo` and `can_redo` from the same snapshot. Empty history is an unchanged success so clients can safely inspect a boundary. New edits keep using `commit`, which invalidates redo. Future compound edits must remain one `Edit`.

## Risks / Trade-offs

A queued request could outlive a document or client. Discard cancelled requests before execution, bound the queue, reject stale targets and read context after an uncertain transport outcome before retrying.
