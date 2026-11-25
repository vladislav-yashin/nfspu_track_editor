# Editor MCP Delta

## ADDED Requirements

### Requirement: Inspect a static model through MCP

The local MCP endpoint SHALL offer `inspect_object_import` for bounded Base64-encoded self-contained GLB data and optional track-texture bindings. It SHALL use the editor's import profile and report the active document ID and revision, dimensions, pivot, material bindings, and diagnostics without changing document state.

#### Scenario: Inspect an import candidate

- **WHEN** a client submits a valid GLB for the active document
- **THEN** the tool returns the conversion summary and current document context
- **AND** the revision and history are preserved

#### Scenario: Reject unsupported input

- **WHEN** the input is oversized, malformed, references external resources, or targets an unavailable document
- **THEN** the tool returns a structured error and preserves the document

### Requirement: Import and place a static model through MCP

The local MCP endpoint SHALL offer `import_object` using Base64-encoded GLB data, the active document ID, expected revision, placement position, optional rotation, and optional material-to-texture bindings. It SHALL use the editor's validation, conversion, and shared history.

#### Scenario: Commit a valid import

- **WHEN** the document and revision match and the model, bindings, and placement are valid
- **THEN** the tool returns the asset tag, placement ID, new revision, and conversion diagnostics
- **AND** the new asset is available from `list_track_assets`, the placement is visible through `list_objects` and the viewport, and one Undo step covers the import

#### Scenario: Reject a stale or invalid import

- **WHEN** the request is stale or import validation fails
- **THEN** the tool returns a structured error and preserves the library, textures, placements, revision, and history
- **AND** reusing the original revision of a successful import returns a conflict without creating another asset
