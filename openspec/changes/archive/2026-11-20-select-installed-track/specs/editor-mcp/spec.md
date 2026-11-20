## MODIFIED Requirements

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
