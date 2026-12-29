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

### Requirement: Change EDG membership through MCP

`create_collision_edges` and `delete_collision_edges` SHALL require `document_id`, `expected_revision` and a nonempty bounded array of ordered endpoint pairs with material or unique existing IDs respectively. Each success SHALL return affected IDs, resulting count and revision and produce one shared undo entry.

#### Scenario: Append walls

- **WHEN** two valid edges are submitted together
- **THEN** the tool appends them in order, returns their new IDs and exposes both to listing, overlay and contact probes

#### Scenario: Delete nonadjacent records

- **WHEN** a client deletes two records by current IDs
- **THEN** the tool returns deleted IDs in the previous numbering, compacts survivors in order and clears or remaps the selection without retargeting it

#### Scenario: Reject an unsafe edit

- **WHEN** the context is stale, EDG absent, an ID duplicate or missing, an endpoint invalid or collapsed, material unsupported, a limit exceeded or no usable wall would remain
- **THEN** the tool identifies the failure and leaves all edges, revision, selection and history unchanged

### Requirement: Traverse one shared history entry through MCP

The endpoint SHALL expose `undo` and `redo` with required `document_id` and `expected_revision`. Each successful traversal SHALL use the toolbar history, increment revision once, invalidate transient editor drafts as the toolbar does and return `document_id`, `revision`, `changed`, `can_undo` and `can_redo`. Context SHALL include both availability flags, false without a document. Traversal SHALL leave disk contents unchanged.

#### Scenario: Reverse a manual change

- **WHEN** the client calls `undo` at the current revision after a toolbar edit
- **THEN** the viewport and document show the prior state and `changed` and `can_redo` are true

#### Scenario: Restore a compound entry

- **WHEN** the client calls `redo` after a split import was undone in the editor
- **THEN** all imported assets, textures and placements return together in one revision

#### Scenario: Reach a boundary

- **WHEN** the requested stack is empty at a matching revision
- **THEN** `changed` is false and revision, drafts and both stacks are preserved

#### Scenario: Reject a race

- **WHEN** the document is absent, replaced or edited before a queued traversal runs
- **THEN** a structured missing-context or conflict error leaves the current document and history intact

#### Scenario: Branch after undo

- **WHEN** a new edit commits after an undo
- **THEN** context reports `can_redo` false and redo cannot revive the discarded branch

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

### Requirement: Transform supported scene placements through MCP

`scale_object`, `duplicate_object` and `snap_object_to_ground` SHALL require `document_id`, `expected_revision` and `object_id`. One effective call SHALL update all live members of a split model together, refresh the viewport and return affected IDs, resulting transforms and revision in one undoable edit.

#### Scenario: Reject a conflicting or unsupported request

- **WHEN** the revision or document differs, an ID is absent, a world article is targeted or a group member cannot be serialized
- **THEN** the response identifies the conflict or unsupported target and leaves selection, revision, placements and history intact

#### Scenario: Scale on local axes

- **WHEN** a client sets `scale` to [2, 1, 0.5] on a capable rotated GEOM placement
- **THEN** the absolute local scale changes about its pivot, list and selection reads show the scale and a subsequent move preserves it through staging and reopening

#### Scenario: Preserve legacy scale

- **WHEN** a scale is nonpositive, nonfinite or anisotropic on a uniform-only record
- **THEN** the entire call fails without approximating the scale or modifying history

#### Scenario: Clone an imported group

- **WHEN** the client duplicates one member with an optional finite world XYZ offset defaulting to zero
- **THEN** all live parts get fresh IDs and a separate group with matching assets, orientation and scale at the offset positions, and undo then redo restores the same clone IDs without changing the original

#### Scenario: Ground a raised placement

- **WHEN** the client snaps a prop above multiple drivable patches within the numerical support contract
- **THEN** the highest drivable patch covering the target pivot in XZ and at or below its Y supplies the reported contact height and source, excluding the moving group's own scene triangles
- **AND** only Y changes until the lowest transformed vertex of the group reaches that height

#### Scenario: Avoid spurious movement

- **WHEN** no patch or drawable bounds exist, or the prop already rests at the target height
- **THEN** the first two cases return an error and the last reports unchanged, with no revision or history change in any case

#### Scenario: Reject an unsupported numerical contact

- **WHEN** the target pivot has nonfinite X or Z or either exceeds ±100,000 metres, a member pivot, contact, drawable lower bound or proposed placement has absolute Y greater than 256 metres, or finite `f32` placements within those ranges cannot preserve one rigid vertical group translation and an immediate repeated snap without lost offsets, member divergence or buried geometry
- **THEN** the response identifies the unsupported numerical configuration and leaves selection, revision, placements and history intact

#### Scenario: Stage and reopen transformed placements

- **WHEN** the user stages pending scale, clone or ground snap edits outside the source installation
- **THEN** reopening the staged resources preserves the effective transforms, scales, shared assets and materials, and staging leaves the original installation, document dirty state and history intact regardless of selection
- **AND** an in-place save attempted while those edits are pending SHALL fail without saving any resource

### Requirement: Read a directional racing line through MCP

`get_racing_line` SHALL accept the current `document_id`, `expected_revision` and `direction` (`forward` or `backward`) and return document and track IDs, revision, direction, point count, ordered points in game-space metres, source and index convention. Reads SHALL preserve selection, revision, history and dirty state.

#### Scenario: Inspect a pending edit

- **WHEN** a generated circuit with a shifted start has an explicit backward line
- **THEN** the tool returns its current XYZ points in original slice order with CRP indices, suitable for the existing setter, and Undo restores the previous read result

#### Scenario: Inspect generated defaults

- **WHEN** the requested direction uses a generated default
- **THEN** the response labels it derived and its XZ values agree with the staged LSP after index mapping

#### Scenario: Inspect a native resource

- **WHEN** a stock or installed package has a valid requested LSP only
- **THEN** the tool returns that direction in native CRP order with XZ points and indicates unavailable heights

#### Scenario: Reject unreliable data

- **WHEN** the document is absent or stale, the direction invalid, or the requested resource missing, malformed, non-finite or mis-sized
- **THEN** a structured diagnostic distinguishes the cause without substituting a different line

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

### Requirement: Read complete track geometry through MCP

`get_track_geometry` SHALL require `document_id`, `expected_revision`, a section (`slices`, `vertices`, `polygons` or `instances`), a zero-based offset and a positive bounded limit. It SHALL return document and track IDs, revision, section total, entries, nullable next offset and completeness diagnostics without changing selection, history, dirty state or revision.

#### Scenario: Read a banked road

- **WHEN** a client reads slices of a generated circuit with a displaced start
- **THEN** each record gives original and CRP indices, centerline XYZ, both edge XYZ coordinates, width and elevations in metres with Y up

#### Scenario: Reassemble the mesh

- **WHEN** the client follows all pages of a supported track
- **THEN** every committed instance (`object_id` and local-to-world transform), mesh vertex (`mesh_id`, `vertex_id`, local XYZ) and polygon (`mesh_id`, `polygon_id`) is addressable exactly once per source identity, with ordered vertex references, UV and material or texture bindings where present, and visual or collision role

#### Scenario: Read installed geometry

- **WHEN** an installed track lacks authored edges or contains unsupported primitives
- **THEN** the response distinguishes native, derived and unavailable data and identifies omissions without claiming complete coverage

#### Scenario: Prevent mixed snapshots

- **WHEN** a page request is stale, out of bounds, exceeds limits or has no active document
- **THEN** the tool returns a structured error without data from a different revision

### Requirement: Report transparent material conversion

The editor SHALL include BLEND in the material descriptions and split summary of supported model inspections and include a target-renderer warning in inspection, import and export validation.

#### Scenario: Import a mixed GLB

- **WHEN** one valid file contains a mix of OPAQUE, MASK and BLEND parts
- **THEN** inspection does not mutate the document and one successful import increments its revision only once
- **AND** an incompatible profile produces an import error without a partial edit

### Requirement: Preview models and textures through MCP

`get_asset_preview` SHALL take `document_id`, `expected_revision`, optional `max_dimension` (1–2048) and either `kind=model` with `asset_tag` or `kind=texture` with `texture_name`. It SHALL return a single inline PNG with the resolved target, document ID, revision and pixel dimensions without altering the viewport, selection, document, history or disk.

#### Scenario: Frame a library model

- **WHEN** a client requests a drawable library tag
- **THEN** the complete model appears in isolation at a repeatable angle with current materials and no other placements

#### Scenario: Inspect replacement pixels

- **WHEN** a client requests a named texture after replacement and again at the revision after Undo
- **THEN** the first image reflects the replacement and the second the restored pixels, with alpha preserved and original source dimensions reported for each effective image

#### Scenario: Reject unusable targets

- **WHEN** the context is stale, target ambiguous or missing, mesh undrawable, size invalid or required rendering unavailable
- **THEN** a structured error identifies the cause without returning a placeholder or prior preview

### Requirement: Capture the live editor viewport through MCP

`get_viewport_screenshot` SHALL return one inline `image/png` block and `document_id`, `track_id`, `revision`, `width` and `height` for the next complete active viewport. Optional `document_id` and `expected_revision` SHALL be checked together when supplied. The tool SHALL accept optional `max_dimension` from 1 to 2048 and preserve orientation and aspect ratio. It SHALL leave view, selection, history, document and files unchanged.

#### Scenario: Inspect a committed edit

- **WHEN** a client requests an image after an object move with the returned revision
- **THEN** the image shows the new placement from the current view, including visible selection and viewport overlays, without controls outside the viewport

#### Scenario: Exclude unrelated pixels

- **WHEN** a high-DPI viewport is resized or partially covered by a dialog
- **THEN** the response contains only correctly clipped viewport pixels or a structured unavailable error without an image

#### Scenario: Reject stale frames

- **WHEN** the document changes between request and reply
- **THEN** a conflict is returned without an image

#### Scenario: Handle unavailable capture

- **WHEN** no document, an active drag, busy queue, missing renderer, invalid size, resource limit or deadline prevents capture
- **THEN** the client receives a bounded structured failure and subsequent captures remain possible

### Requirement: List the selected installation through MCP

`list_tracks` SHALL return sorted editable IDs, stock or Track Loader origin, active ID if any and a catalogue token without opening a track, changing history or accepting a filesystem path.

#### Scenario: Mixed catalogue

- **WHEN** a stock track, a valid package without cameras and malformed or conflicting packages coexist
- **THEN** the result matches desktop discovery and includes the valid package only once alongside the stock track

#### Scenario: No installation selected

- **WHEN** the editor has no selected installation
- **THEN** the call reports `no_installation` and does not search the machine

### Requirement: Switch the active track through MCP

`open_track` SHALL require a listed ID, current catalogue token and matching active document identity and revision or explicit absence. It SHALL open a fresh document and viewport only for a clean, idle editor, without writing to disk or joining a batch.

#### Scenario: Successful switch

- **WHEN** the client opens a discovered package with no cameras from a clean session
- **THEN** the editor uses manifest filenames, replaces the viewport, resets selection and history, returns a fresh UUID and revision, and rejects edits addressed to the previous UUID

#### Scenario: Switch with an untouched selection

- **WHEN** the current document is clean and the selected item's inspector fields are unchanged
- **THEN** opening another track clears selection and displays the new camera and object counts
- **AND** unapplied field edits still block switching

#### Scenario: Refuse replacement

- **WHEN** the catalogue or document changed, an edit or dialog is pending, the document is dirty or the ID is unknown
- **THEN** the call reports the reason without showing a confirmation dialog or changing the active session

#### Scenario: Read-only failure

- **WHEN** a recovery journal requires action, a resource fails to load or preview construction fails
- **THEN** the previous document, history, viewport and installation files remain intact and the client receives an actionable error

### Requirement: Bound and cancel path preparation through MCP

The editor SHALL prepare a self-contained high-resolution local model through a single path request without increasing the inline GLB limits. Preparation SHALL be cancellable before committing the edit and SHALL recheck the document revision.

#### Scenario: Accept one source file

- **WHEN** the local GLB exceeds one decode window but fits the path and active document budgets
- **THEN** inspection and import use the same plan and report the decoded mip workload
- **AND** one successful import adds one revision for all groups

#### Scenario: Cancel while preparing

- **WHEN** the worker observes cancellation before it publishes the edit
- **THEN** the editor discards the prepared data and retains the old revision, history and resources

### Requirement: Update an authored circuit through MCP

`update_circuit` SHALL require `document_id`, `expected_revision` and a complete replacement route in game-space metres for the active generated circuit. It SHALL preserve identity and unrelated edits and return changed status, revision and slice count. It SHALL NOT publish files.

#### Scenario: Regenerate a route

- **WHEN** a valid route with compatible dependencies changes
- **THEN** the viewport and collision reflect the new road at one new revision and one Undo or Redo switches the complete state

#### Scenario: Keep identical data

- **WHEN** an equivalent unchanged route is submitted
- **THEN** the result indicates no change and preserves revision and history

#### Scenario: Protect existing work

- **WHEN** the document is stale or lacks a valid marker, route shapes are mixed, a bend folds, or dependent edits cannot be preserved
- **THEN** the tool reports the conflict or failing dependency and leaves the document, history and packages intact

### Requirement: Patch existing environment records through MCP

`set_environment` SHALL accept a nonempty named patch with document ID and expected revision. The editor context SHALL identify verified controls, selectors, bounds, units and current values or explain why editing is unavailable. A verified fixture SHALL support sun lighting direction through sun offsets, sky colour endpoints, scene and sky fog, rain and snow.

#### Scenario: Edit several controls

- **WHEN** a current request changes sun offset, a sky colour, scene fog and rain at an existing weather key
- **THEN** the response reports resulting values and revision, the change forms one undoable edit and untouched keys, sky fog and snow remain unchanged

#### Scenario: Change the full weather curve

- **WHEN** a client applies snow to all existing weather keys
- **THEN** every selected key changes without inserting keys or altering key positions

#### Scenario: Reject an unsafe edit

- **WHEN** the revision is stale, the sky group is incomplete, a field or layout is unsupported, selectors overlap or one value is out of range
- **THEN** the response identifies the problem and leaves all resource bytes, history and revision unchanged

### Requirement: Preserve environment changes through staging and export

The editor SHALL stage edited sky bytes with their complete sky group, propagate them into eligible Track Loader exports under the expected resource names, preserve all unrelated data and leave the source installation unchanged.

#### Scenario: Round-trip a patch

- **WHEN** a patched document is staged and an eligible package is exported and reopened
- **THEN** decoded values match the patch, untouched binary spans and companion files are byte-identical and no environment texture archive changed

#### Scenario: Undo and redo before staging

- **WHEN** the environment patch is undone and then redone
- **THEN** snapshots after each operation respectively contain the original and the edited sky bytes

#### Scenario: Source drift

- **WHEN** a sky resource changes externally after editing
- **THEN** publication is refused with a resource diagnostic and the pending patch is retained

### Requirement: Install a Track Loader archive into managed staging via MCP

`install_track` SHALL publish one validated schema 1 ZIP from the configured inbox into a separate configured staging root only. It SHALL check the expected digest, refuse overwrite, preserve declared filenames and return a durable receipt, ID, relative location and warnings. No game files, plugins or document state SHALL change. It SHALL require a supported Track Loader target profile and report the checked profile, compatibility findings and runtime prerequisites.

#### Scenario: Stage a valid export

- **WHEN** the archive has custom resource names and a complete optional sky group
- **THEN** the staged package is discoverable by the loader package reader with the original bytes and a receipt valid across editor restarts

#### Scenario: Reject unsafe input

- **WHEN** the target overlaps a game directory, a name aliases another entry, a path escapes, a link intervenes, a limit is exceeded or the digest differs
- **THEN** the operation reports the cause and publishes nothing

#### Scenario: Reject validation or destination conflicts

- **WHEN** the manifest or resources fail validation or the ID or directory already exists
- **THEN** the result identifies the failure and leaves all existing packages unchanged

#### Scenario: Incompatible loader

- **WHEN** the requested profile cannot read the manifest metadata or texture sizes
- **THEN** the tool identifies the unsupported feature and publishes nothing without silently changing the archive

### Requirement: Remove only intact managed packages via MCP

`uninstall_track` SHALL accept a matching receipt and track ID only, verify the entire installation against the recorded inventory and remove only that managed package. Both tools SHALL reject batch execution and recover interruptions without exposing incomplete packages.

#### Scenario: Remove the managed copy

- **WHEN** a matching, unchanged installation is removed
- **THEN** the package disappears from staging, its receipt is retired and the archive, siblings and game remain unchanged

#### Scenario: Refuse ambiguous ownership

- **WHEN** the receipt is unknown or reused, the root or ID differs, or any file was added, removed, replaced by a link or modified
- **THEN** the tool reports a conflict and removes nothing

#### Scenario: Recover a failed transaction

- **WHEN** the process stops during publication or removal
- **THEN** recovery reconciles the recorded operation to an intact managed package or its absence without touching unmanaged data

### Requirement: Native road collision refinement
The editor SHALL expose revision-scoped MCP inspection, preview and atomic refinement of supported collision-only Road triangle grids using world-space heights, without editing visible meshes or the input installation.

#### Scenario: An agent repairs a banked corner
- **WHEN** an agent submits a valid bounded grid batch at the current revision
- **THEN** preview changes no state, apply advances one undoable revision, and the staged CRP preserves primitive identity, winding, surface bindings and boundary continuity.

#### Scenario: An unsafe edit is refused
- **WHEN** a target is visible, unsupported, stale or its proposed shared edge would open a seam
- **THEN** no part of the batch is applied.

### Requirement: Explicit save to the installed track
The editor SHALL expose an explicit MCP operation that saves supported changes to the currently open game-installed CustomTracks package in place, using the existing recovery-aware desktop save transaction. This operation SHALL not accept an alternative destination. Dry-run and commit SHALL require matching document and revision, identify the installed target and resources, and SHALL NOT discard undo history.

#### Scenario: An agent intentionally saves the installed Road correction
- **WHEN** an agent previews save_installed_track, verifies the absolute package directory and explicitly confirms overwrite
- **THEN** the selected installed package's CRP and eligible markers are saved together, with actual paths, updated dirty state and revision returned.

#### Scenario: External changes or unsupported pending edits
- **WHEN** a resource or marker has changed externally, a journal awaits recovery, or a staged-only edit is pending
- **THEN** the editor refuses the in-place write, makes no partial save, and reports the reason.
