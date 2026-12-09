# editor-mcp Specification

## Purpose

An external MCP client can inspect the live editing context and make bounded camera edits in the same document as the user.

## Requirements

### Requirement: Connect to the running editor

The application SHALL provide a user-enabled local MCP endpoint for typed editor operations. The endpoint SHALL accept connections only on loopback and reject disallowed HTTP origins and Host headers without requiring a session credential.

#### Scenario: Connect an authorized client

- **WHEN** a local MCP client connects to the enabled endpoint without an `Authorization` header
- **THEN** the client can discover the tools for reading editor context and moving a camera

#### Scenario: Reject unauthorized calls

- **WHEN** a request carries a disallowed `Origin` header or a Host that does not match the bound loopback address
- **THEN** the endpoint rejects the request before reading or mutating the document

### Requirement: Reuse the MCP port

The editor SHALL remember the first automatically assigned loopback port in local settings and reuse it when the server is enabled again, including after restarting the application. The user SHALL be able to change the remembered port while the server is disabled.

#### Scenario: Reuse a remembered port

- **WHEN** the editor starts and the user enables the MCP server with a remembered port
- **THEN** the endpoint listens on that port

#### Scenario: Remember the first automatic port

- **WHEN** no port is remembered and the user enables the MCP server
- **THEN** the endpoint binds an available loopback port, reports it, and saves it for later starts

#### Scenario: Change the port manually

- **WHEN** the server is disabled and the user enters a valid port and leaves the field
- **THEN** the editor saves that port and uses it the next time the server is enabled

#### Scenario: Remembered port is unavailable

- **WHEN** the remembered port cannot be bound
- **THEN** the editor reports the error, keeps the remembered port, and does not select a different port

### Requirement: Read active editing context

The MCP endpoint SHALL return a snapshot containing the active document ID, track ID, document revision, and any selected camera's ID and position.

#### Scenario: Inspect the selected camera

- **WHEN** a client requests context while a camera is selected
- **THEN** it receives the active document identifiers and revision with the selected camera's current coordinates

#### Scenario: Inspect an empty session

- **WHEN** a client requests context with no open document or no selected camera
- **THEN** the response explicitly indicates which context is missing

#### Scenario: Inspect context after switching tracks

- **WHEN** the user opens a different track and a client requests context
- **THEN** the snapshot contains the newly opened track's ID and a fresh document ID

### Requirement: Apply a revision-checked camera edit

A camera move through MCP SHALL require the active document ID, expected document revision, selected camera ID, and new position. The editor SHALL validate and commit the move through the same history as a manual edit.

#### Scenario: Commit a valid camera move

- **WHEN** the supplied identifiers and revision match the active context and the requested position is valid and differs from the current position
- **THEN** the editor returns the committed revision and resulting position, updates the viewport, and records one undo entry

#### Scenario: Reject a stale request

- **WHEN** the request's document ID, camera ID, or expected revision differs from the active context
- **THEN** the editor returns a conflict and leaves the document and history intact

#### Scenario: Repeat a committed request

- **WHEN** the client resends a successful move using its original expected revision
- **THEN** the editor returns a conflict and creates no additional history entry

### Requirement: Discover placed objects
The local MCP endpoint SHALL expose the active document ID and revision alongside the list of existing SCN objects and CRP articles, including their IDs, source types, names, positions, and rotation offsets in degrees.

#### Scenario: Enumerate scene objects
- **WHEN** an authorized client requests the object list
- **THEN** it receives the active document context and its surviving object placements, regardless of the current selection

### Requirement: Read the active object selection

The local MCP endpoint SHALL expose a read-only `get_selected_object` tool with no arguments. The tool SHALL return `document_id`, `track_id`, `revision`, and a nullable `selected_object` from one snapshot of the active editor state. The object SHALL use the same representation as one entry in `list_objects`.

#### Scenario: Read a placement selected in the editor

- **WHEN** the user selects an SCN placement or CRP article from the object list or viewport in Objects mode and a client calls the tool
- **THEN** the response identifies the placement shown in the inspector and contains its ID, name, source, game-space position, and rotation offsets in degrees
- **AND** the response contains the active document ID, track ID, and revision, which let the client address the placement with the existing object tools

#### Scenario: Read one placement that belongs to a model group

- **WHEN** the placement shown in the inspector belongs to a model group
- **THEN** `selected_object` contains that placement's ID and the existing `model_group` field in the same format as `list_objects`

#### Scenario: Read a transform during and after a gizmo drag

- **WHEN** the client reads the selected object during an uncommitted gizmo drag and again after the user commits it
- **THEN** the first response contains the last committed transform and revision, and the second contains the newly committed transform and revision

#### Scenario: Read an open document without an active object selection

- **WHEN** the user has cleared the selection, the selected placement has been removed, or the editor is in Cameras or Edges mode
- **THEN** the response succeeds with the active document context and `selected_object: null`
- **AND** returning to Objects mode exposes the retained selection if the editor still has one

#### Scenario: Read after opening another track

- **WHEN** the user opens a different track and the client calls the tool before the user selects an object there
- **THEN** the response contains the new document context and `selected_object: null`, even if the new track contains an object with the previous selection's ID

#### Scenario: Read without an open document

- **WHEN** the client calls the tool while no document is open
- **THEN** the response succeeds with `document_id`, `track_id`, `revision`, and `selected_object` all set to `null`

#### Scenario: Preserve editor state on read

- **WHEN** the client calls the tool
- **THEN** the selected item, document revision, dirty state, and undo and redo history remain unchanged by the call

### Requirement: Apply revision-checked object edits
The MCP endpoint SHALL expose typed operations to move, rotate, and delete an existing object by ID. Each operation SHALL require the active document ID and expected revision and use the same edit history and validation as the editor.

#### Scenario: Commit a valid object edit
- **WHEN** the document ID, revision, and object ID are current and the input is valid
- **THEN** the tool returns the resulting revision and object state, or a null object for deletion
- **AND** a changed placement produces one undo entry and updates the viewport

#### Scenario: Reject stale, missing, or invalid input
- **WHEN** an edit refers to a different document, a stale revision, or a missing object, or specifies an invalid transform
- **THEN** the tool returns an error and leaves the document and history intact

### Requirement: Discover the track textures used by an object

The local MCP endpoint SHALL expose a read-only operation to list an existing object's replaceable FSH texture names, current dimensions (`width` and `height`), original dimensions (`original_width` and `original_height`), and replacement state alongside the active document ID and revision.

#### Scenario: List textures for an object

- **WHEN** an authorized client requests textures for an object ID from the active document
- **THEN** it receives one entry per replaceable texture used by the object, regardless of the current selection
- **AND** an object without a replaceable texture returns an empty list with the active document context

#### Scenario: Reject unavailable object context

- **WHEN** the document ID no longer matches or the requested object does not exist
- **THEN** the tool returns a structured error and leaves the document intact

### Requirement: Replace a shared track texture through MCP

The MCP endpoint SHALL accept the active document ID, expected revision, FSH texture name, and Base64-encoded PNG data for a shared texture replacement. The operation SHALL accept PNGs at the original dimensions or larger with the same aspect ratio and use the same PNG validation and shared edit history as the editor.

#### Scenario: Commit a replacement

- **WHEN** the document and revision match, the texture is replaceable, and the PNG is valid and changes the current image
- **THEN** the tool returns the resulting revision and texture state, including the current and original dimensions
- **AND** the viewport refreshes every surface using the entry and the edit adds one Undo step

#### Scenario: Reject stale or invalid input

- **WHEN** the document or revision is stale, the texture is unavailable, or the PNG input fails validation
- **THEN** the tool returns a structured error and preserves the active image and history
- **AND** stale requests return a conflict, including a retry with the original expected revision after a successful change

#### Scenario: Repeat the current image

- **WHEN** the request uses the current revision and the PNG decodes to the currently displayed dimensions and pixels
- **THEN** the tool returns the current texture state and revision and records no edit

### Requirement: Discover placeable track assets

The local MCP endpoint SHALL expose the active document ID, revision, and whether object creation is available, alongside the drawable library assets with their source tags and names.

#### Scenario: List placeable assets

- **WHEN** an authorized client requests the track asset list
- **THEN** it receives the active document context and one entry per drawable library asset, including assets not yet placed in the forward scene

#### Scenario: Report unavailable creation

- **WHEN** the active track has no forward scene or no drawable library assets
- **THEN** the response indicates that object creation is unavailable while preserving the document context

### Requirement: Create an object through MCP

The MCP endpoint SHALL create a new forward scene placement from a placeable asset tag using the active document ID, expected revision, game-space position, and optional world-axis rotation offset in degrees. The operation SHALL use the same validation and shared edit history as the editor.

#### Scenario: Commit a valid creation

- **WHEN** the document ID and revision are current, the asset tag is placeable, and the transform is valid
- **THEN** the tool returns the resulting revision and created object with a new stable ID
- **AND** the viewport updates and the creation adds one Undo step

#### Scenario: Reject a stale or invalid creation

- **WHEN** the request uses a stale document ID or revision, references an unavailable asset, or specifies a non-finite coordinate
- **THEN** the tool returns a structured error and leaves the document and history intact
- **AND** a repeated successful request using its original revision returns a conflict and creates no additional object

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

### Requirement: Create and stage a circuit through MCP

The MCP server SHALL expose tools that generate a circuit package from structured route data, open the generated track for editing, and stage the resulting edits. It SHALL use the same cross-engine resource validation and target-specific registration preparation as the UI.

#### Scenario: Author a circuit through MCP

- **WHEN** a client submits a valid route and staging path
- **THEN** the editor returns the staged path and track ID
- **AND** the client can use existing scene editing tools on the generated track and stage the result using the current document revision

#### Scenario: Stage a circuit for both engines through MCP

- **WHEN** a client stages a valid generated circuit for selected installations of the original PC v3.5 game with NFS5 Enhanced and OpenUnleashed
- **THEN** the result identifies the shared track resources and the registration prepared for each installation

#### Scenario: Report a compatibility failure through MCP

- **WHEN** the shared compatibility checks reject a resource or an installation cannot be registered safely
- **THEN** the tool returns a structured diagnostic identifying the problem and preserves the current document revision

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

### Requirement: Expose drivable surface editing through MCP

The MCP endpoint SHALL expose the active document's drivable surface map and allow an authorized client to assign surface types to route sections or existing road primitives using the active document ID and expected revision.

#### Scenario: Read and edit surfaces

- **WHEN** a client requests the surface map and then submits valid assignments with the current revision
- **THEN** the tool returns the updated surface map and revision
- **AND** the change uses the shared history and one Undo step

#### Scenario: Reject a stale or invalid surface edit

- **WHEN** the document or revision is stale, a surface type is unknown, or a target section cannot carry collision
- **THEN** the tool returns a structured error and preserves the document and history

### Requirement: Expose batch collision-edge editing through MCP

The MCP endpoint SHALL expose the active track's EDG records and allow an authorized client to replace several existing records in one revision-checked edit. It SHALL return the affected record IDs and the new revision.

#### Scenario: Replace several edges

- **WHEN** a client submits valid replacements for existing edge IDs with the current document and revision
- **THEN** the tool returns every affected ID, the new revision, and a changed flag
- **AND** one Undo step restores all previous records

#### Scenario: Reject an invalid batch

- **WHEN** any record is missing, invalid, or the revision is stale
- **THEN** the tool returns a structured error identifying the record and leaves every edge unchanged

### Requirement: Expose start, direction, and racing-line tools through MCP

The MCP endpoint SHALL allow an authorized client to set a generated circuit's start position, race direction, and forward or backward racing line using the active document ID and expected revision.

#### Scenario: Apply a valid start or line

- **WHEN** the client submits a valid start, direction, or racing line with the current revision
- **THEN** the tool returns the new revision and the resulting start or line summary
- **AND** subsequent staging uses the updated gameplay data

#### Scenario: Reject invalid gameplay placement

- **WHEN** the start is off the drivable road, the direction is unsupported, or a line is open, mis-sized, or outside the road corridor
- **THEN** the tool returns a structured diagnostic with the offending position or point index
- **AND** the previous gameplay data remains unchanged

### Requirement: Expose a collision probe through MCP

The MCP endpoint SHALL expose a read-only collision probe for a game-space point with optional velocity and car-box input. The result SHALL identify the patch and edge involved and the reason a contact occurs or is suppressed.

#### Scenario: Probe a point

- **WHEN** a client submits a point and optional motion or car-box input
- **THEN** the tool returns the patch flags and height, edge ID and material, contact point, and outcome reason
- **AND** the document revision and history are unchanged

#### Scenario: Probe without a track

- **WHEN** no track is open or the track has no collision data
- **THEN** the tool returns a structured error that identifies the missing context

### Requirement: Validate a track package through MCP

The local MCP endpoint SHALL expose validation of a prepared circuit package or the active document's staged output, including the requested racer count and optional registration targets. The response SHALL include every diagnostic, the overall publishable state, and the prepared package location.

#### Scenario: Validate a valid package

- **WHEN** a client submits a valid package or document context
- **THEN** the tool returns a success result, the validation summary, and the prepared package location
- **AND** no source installation files are changed

#### Scenario: Return all package errors

- **WHEN** validation finds one or more errors
- **THEN** the tool returns a structured error containing every diagnostic with its code, severity, location, resource, and record or edge ID
- **AND** no package is published

#### Scenario: Reject stale or invalid context

- **WHEN** the document or revision is stale, the package path is unavailable, or a registration target cannot be read
- **THEN** the tool returns a structured error and preserves the current document and packages

### Requirement: Validate registration targets through MCP

The MCP endpoint SHALL expose a non-mutating registration preflight for each selected installation and optional save directory. It SHALL report track-ID, catalogue-ID, display-name, locale, and saved-record compatibility before any registration files are written.

#### Scenario: Report compatible targets

- **WHEN** a client submits readable installation and save paths for a valid circuit ID and name
- **THEN** the tool reports each target as compatible for registration
- **AND** no registration file is written

#### Scenario: Report an incompatible profile

- **WHEN** a target's saved records differ from its catalogue or the circuit name or IDs conflict
- **THEN** the tool returns a structured diagnostic with the target, record ID, and conflict
- **AND** the target files remain unchanged
