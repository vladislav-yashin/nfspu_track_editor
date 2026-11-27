# Spec Delta

## ADDED Requirements

### Requirement: Inspect a local large model through MCP

The local MCP endpoint SHALL offer inspection of a self-contained GLB by local path without changing document state. The response SHALL include the active document context, source coordinate conversion, baked-transform state, scene bounds, vertex and triangle counts, materials, alpha modes, texture usage, and a proposed split plan when the model exceeds a per-asset budget.

#### Scenario: Inspect a path-backed model

- **WHEN** an authorized client submits an existing local GLB path
- **THEN** the tool returns the conversion summary, bounds, counts, materials, and split plan
- **AND** the revision and history are unchanged

#### Scenario: Reject an unavailable or oversized path

- **WHEN** the path does not exist, is not a self-contained GLB, or exceeds the configured path-import memory limit
- **THEN** the tool returns a structured error that identifies the path and limit
- **AND** no document state is changed

### Requirement: Import a local large model through MCP

The local MCP endpoint SHALL offer import of a GLB by local path using the active document ID, expected revision, placement, optional rotation, optional texture bindings, and optional split configuration. It SHALL use the editor's validation, splitting, texture allocation, and shared history.

#### Scenario: Commit a split path import

- **WHEN** the document and revision match, the path is readable, and the model fits the configured budgets after splitting
- **THEN** the tool returns every created asset tag, every placement ID, the new revision, and the split diagnostics
- **AND** the placements are visible through `list_objects` and the viewport
- **AND** one Undo step removes the complete import

#### Scenario: Reject a stale or invalid path import

- **WHEN** the request is stale, the path is unavailable, or splitting cannot satisfy the budgets
- **THEN** the tool returns a structured error and preserves the document, textures, placements, revision, and history
- **AND** reusing the original revision of a successful import returns a conflict

### Requirement: Keep the Base64 import tools compatible

The MCP endpoint SHALL continue to accept the existing Base64 GLB inspection and import requests with their existing limits and response fields. Path-based operations SHALL be additive and SHALL NOT require clients to change existing requests.

#### Scenario: Use an existing Base64 request

- **WHEN** a client sends the existing `inspect_object_import` or `import_object` request
- **THEN** the tool accepts it under the existing body and decode limits
- **AND** the response remains valid for existing clients
