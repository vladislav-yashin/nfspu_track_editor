# Spec Delta

## ADDED Requirements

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
