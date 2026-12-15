## ADDED Requirements

### Requirement: Inspect a placed visual mesh through MCP

`edit_mesh` in inspect mode SHALL take `document_id`, `expected_revision`, `object_id`, `section`, `offset` and `limit`. It SHALL expose revision-scoped mesh, vertex and polygon IDs, editing capabilities, limits and totals for a selected placement without changing editor state.

#### Scenario: Find seam corners

- **WHEN** a client pages through vertices and polygons of an imported static placement
- **THEN** pages cover each item once, showing local XYZ metres, ordered triangle indices, per-corner UVs, texture names and material references

#### Scenario: Continue after an intervening edit

- **WHEN** the client requests another page with an obsolete revision
- **THEN** the response reports a conflict without mixing snapshots

### Requirement: Change a placed visual mesh through MCP

`edit_mesh` in write mode SHALL accept the current document ID, expected revision, object and mesh IDs and a bounded list of absolute local vertex moves and triangle additions, replacements or removals. Each new face SHALL reference three existing vertices, a compatible material and three UV pairs. Edits SHALL affect only the targeted static decorative placement.

#### Scenario: Revise a shared imported model

- **WHEN** one of two placements sharing an asset receives a vertex move and a triangle replacement
- **THEN** one undoable revision reports affected counts, the viewport and staged reopen show the new shape only on the target and gameplay resources remain unchanged

#### Scenario: Reject an unsafe edit

- **WHEN** any operation has a stale or repeated target, missing index, invalid attribute, degenerate result, empty mesh, unsupported layout, gameplay dependency or exceeded budget
- **THEN** an error identifies the failed target or limit and no part of the change, private asset or undo entry remains

#### Scenario: Restore binding on undo

- **WHEN** the client undoes the first effective mesh edit and redoes it
- **THEN** undo restores the original asset reference and redo restores the modified geometry and attributes
