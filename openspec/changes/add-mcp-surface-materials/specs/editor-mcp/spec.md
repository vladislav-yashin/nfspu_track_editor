## ADDED Requirements

### Requirement: Assign a texture locally through MCP

`assign_texture` SHALL require `document_id`, `expected_revision`, `object_id`, a compatible existing track texture name and an explicit whole-placement or single-polygon target. Polygon targets SHALL include mesh and polygon IDs. The tool SHALL preserve pixels, UVs, alpha mode, material flags and unrelated instances.

#### Scenario: Retexture a single triangle

- **WHEN** a client selects one triangle within a shared primitive
- **THEN** only that triangle samples the chosen texture in the viewport and staged reopen, and the response reports the revision and changed face count

#### Scenario: Retexture an object

- **WHEN** all faces of an imported placement accept a new binding
- **THEN** one undoable edit updates every face of that placement and object texture discovery reflects its new binding

#### Scenario: Reject partial assignment

- **WHEN** any targeted face cannot use the texture, the texture is missing or the document context is stale
- **THEN** the tool reports the conflict or incompatible target without changing any face or history

### Requirement: Edit visual UV corners through MCP

`edit_uv` SHALL require `document_id`, `expected_revision`, object and mesh IDs and a bounded list of absolute finite UV0 pairs by polygon ID and ordered corner index 0 through 2. Repeat addressing SHALL retain out-of-range values.

#### Scenario: Separate a shared corner

- **WHEN** one corner sharing a UV index is changed to [1.5, 0.25] on a repeating material
- **THEN** only that corner changes in inspection, viewport and staged reopen, the response reports count and revision, and one undo restores original UVs

#### Scenario: Reject invalid corner changes

- **WHEN** a corner is repeated or missing, context is stale, values are invalid, a budget is exceeded or the layout is unsupported
- **THEN** the whole operation fails with a diagnostic and unchanged geometry, revision and history
