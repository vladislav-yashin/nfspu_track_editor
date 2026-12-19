## ADDED Requirements

### Requirement: Commit heterogeneous MCP edits atomically

`batch_edit` SHALL require `document_id`, `expected_revision` and 1–256 ordered `operations` tagged by `tool` with `arguments`. It SHALL support `move_camera`, `move_object`, `rotate_object`, `delete_object`, `replace_collision_edges` and `assign_surfaces` under their existing constraints. It SHALL return the document ID, final revision, `changed` and ordered step results. No intermediate state SHALL be visible.

#### Scenario: Commit mixed changes

- **WHEN** a valid batch moves a placement, rotates that placement and changes an edge
- **THEN** the rotation preserves the move, one revision is added and one Undo or Redo traverses the whole batch

#### Scenario: Fail after a valid prefix

- **WHEN** a later step targets an object deleted earlier in the batch
- **THEN** the error includes the zero-based failing index, tool and cause and preserves the original state, selection, dirty flags, revision and both stacks

#### Scenario: Cancel the net effect

- **WHEN** valid operations restore all touched fields to their initial values
- **THEN** `changed` is false and revision, undo and redo are unchanged

#### Scenario: Reject an unsafe envelope

- **WHEN** the target is stale, the list is empty or oversized, or an operation requests nesting or a file write
- **THEN** the request fails without edits or external effects and identifies the offending step when applicable
