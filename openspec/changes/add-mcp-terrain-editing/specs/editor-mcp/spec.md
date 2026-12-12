## ADDED Requirements

### Requirement: Inspect and reshape surrounding visual terrain through MCP

`edit_terrain` SHALL require `document_id` and `expected_revision`. Inspection SHALL page through explicitly selected static visual ground meshes with revision-scoped object, mesh and vertex IDs, world XYZ metres, shared seam membership, limits and eligibility. Writes SHALL accept bounded absolute world Y values by those IDs, preserving XZ and topology.

#### Scenario: Inspect a decorative landscape

- **WHEN** a client inspects a placed static landscape and an ambiguous road border
- **THEN** the result identifies eligible vertices and protected boundaries with reasons, without changing history, revision or selection

#### Scenario: Raise adjacent tiles

- **WHEN** a client raises a seam joining two selected editable tiles
- **THEN** both copies reach the same height in the viewport and staged reopen with updated normals, unchanged UVs and no changes to road, collision, start or racing lines

#### Scenario: Reverse an edit

- **WHEN** a height edit changes multiple tiles
- **THEN** the response reports all affected IDs and the new revision, one undo restores both tiles and redo restores the heights

#### Scenario: Reject an incomplete or unsafe edit

- **WHEN** a request is stale, too large, conflicts at a seam, omits a required tile, crosses a protected boundary, affects gameplay, produces invalid triangles or supplies nonfinite heights
- **THEN** a diagnostic identifies the problem and no geometry, history or revision changes
