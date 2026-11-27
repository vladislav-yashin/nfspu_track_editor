# Spec Delta

## ADDED Requirements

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
