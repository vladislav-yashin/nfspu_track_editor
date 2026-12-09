# Spec Delta

## ADDED Requirements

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
