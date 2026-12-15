# Design

## Context

Individual document methods call `commit` immediately. `Edit::Edges` groups replacements of one kind and `GroupTransform` moves linked placements. Neither composes arbitrary edits.

## Goals / Non-Goals

Reuse existing validators and preserve split groups. Exclude nested calls, file operations, imports, texture uploads, history traversal, selection changes and references to newly allocated IDs.

## Decisions

Define a closed tagged union with each operation's existing payload minus the common target. Validate the entire envelope and aggregate resource budgets before allocation. Resolve IDs from the starting document and evaluate edits sequentially on isolated working state, including effects on linked groups and deleted IDs. Calling public handlers and undoing on failure would advance revisions and destroy redo.

Collect reversible edits in a compound entry applied forward and undone in reverse. Compare final affected state to initial state for cancellation. Recheck target and required camera selection at publication, then commit once and refresh the view. Report per-step effects in input order. Extend the union only after each new operation has isolation and reversal tests.

## Risks / Trade-offs

Large batches can duplicate scene data. Share immutable resources, cap operations at 256, preserve HTTP body limits and enforce existing aggregate edge and surface budgets across the envelope.
