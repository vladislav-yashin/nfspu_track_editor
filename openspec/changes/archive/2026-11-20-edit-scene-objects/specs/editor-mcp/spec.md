# Spec Delta

## ADDED Requirements

### Requirement: Discover placed objects
The local MCP endpoint SHALL expose the active document ID and revision alongside the list of existing SCN objects and CRP articles, including their IDs, source types, names, positions, and rotation offsets in degrees.

#### Scenario: Enumerate scene objects
- **WHEN** an authorized client requests the object list
- **THEN** it receives the active document context and its surviving object placements, regardless of the current selection

### Requirement: Apply revision-checked object edits
The MCP endpoint SHALL expose typed operations to move, rotate, and delete an existing object by ID. Each operation SHALL require the active document ID and expected revision and use the same edit history and validation as the editor.

#### Scenario: Commit a valid object edit
- **WHEN** the document ID, revision, and object ID are current and the input is valid
- **THEN** the tool returns the resulting revision and object state, or a null object for deletion
- **AND** a changed placement produces one undo entry and updates the viewport

#### Scenario: Reject stale, missing, or invalid input
- **WHEN** an edit refers to a different document, a stale revision, or a missing object, or specifies an invalid transform
- **THEN** the tool returns an error and leaves the document and history intact
