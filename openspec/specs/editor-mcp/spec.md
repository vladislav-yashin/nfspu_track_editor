# editor-mcp Specification

## Purpose

An external MCP client can inspect the live editing context and make bounded camera edits in the same document as the user.

## Requirements

### Requirement: Connect to the running editor

The application SHALL provide a user-enabled local MCP endpoint for typed editor operations. The endpoint SHALL require a session credential, accept connections only on loopback, and reject disallowed HTTP origins.

#### Scenario: Connect an authorized client

- **WHEN** an MCP client connects to the enabled endpoint with the session credential
- **THEN** the client can discover the tools for reading editor context and moving a camera

#### Scenario: Reject unauthorized calls

- **WHEN** a request lacks the required credential or carries a disallowed Origin header
- **THEN** the endpoint rejects the request before reading or mutating the document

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

### Requirement: Apply revision-checked object edits
The MCP endpoint SHALL expose typed operations to move, rotate, and delete an existing object by ID. Each operation SHALL require the active document ID and expected revision and use the same edit history and validation as the editor.

#### Scenario: Commit a valid object edit
- **WHEN** the document ID, revision, and object ID are current and the input is valid
- **THEN** the tool returns the resulting revision and object state, or a null object for deletion
- **AND** a changed placement produces one undo entry and updates the viewport

#### Scenario: Reject stale, missing, or invalid input
- **WHEN** an edit refers to a different document, a stale revision, or a missing object, or specifies an invalid transform
- **THEN** the tool returns an error and leaves the document and history intact
