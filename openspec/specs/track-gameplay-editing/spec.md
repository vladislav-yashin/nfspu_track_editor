# track-gameplay-editing Specification

## Purpose

Lets track authors inspect and edit the gameplay layer of a circuit separately from its visual model: drivable surface types, collision barriers, start and direction, racing lines, and collision-contact probes.

## Requirements

### Requirement: Assign drivable surface types

The editor SHALL expose the drivable surface type of road sections and allow an author to assign a type to a route section or an existing road primitive. Surface type 0 SHALL remain non-drivable; nonzero types SHALL use the surface identifiers understood by the game's collision data.

#### Scenario: Assign a surface to a route section

- **WHEN** an author assigns a supported surface type to a range of the route
- **THEN** the generated road collision reports that type for the range
- **AND** the road remains drivable when the assigned type is nonzero
- **AND** the change is one undoable edit

#### Scenario: Read the current surface map

- **WHEN** an author requests the surface map for the active track
- **THEN** the response lists each road section or primitive with its surface type and source article
- **AND** sections with the default template surface are identified

#### Scenario: Reject an unknown surface type

- **WHEN** a request contains a surface type outside the supported range or assigns a nonzero type to a section that cannot carry collision
- **THEN** the editor reports the section and type and leaves the document unchanged

### Requirement: Replace collision edges in a batch

The editor SHALL allow an author to replace the endpoints or wall material of multiple existing EDG records in one edit. The operation SHALL validate every record before applying any change, preserve the EDG header, record order, and bytes outside changed fields, and SHALL NOT add or remove records through replacement.

#### Scenario: Apply a valid batch

- **WHEN** an author submits valid replacements for several existing edge IDs
- **THEN** every replacement is applied as one undoable edit
- **AND** the staged EDG preserves all unaffected records and bytes
- **AND** Undo restores every previous edge in one step

#### Scenario: Reject a batch with one invalid record

- **WHEN** one replacement has non-finite coordinates, a degenerate XZ direction, an excessive extent, an unknown material, or a missing ID
- **THEN** the editor reports that record ID and leaves every edge unchanged
- **AND** the document revision and history are unchanged

#### Scenario: Reject adding or removing records

- **WHEN** a replacement request attempts to add or delete an EDG record
- **THEN** the editor reports that record addition and removal are unavailable through replacement
- **AND** the existing EDG remains unchanged

### Requirement: Set the start position and direction

For a generated circuit, the editor SHALL accept an explicit start position along the route and a forward or backward race direction. It SHALL generate the corresponding start scene trigger and SHALL keep the start data consistent with the physical road and barriers.

#### Scenario: Set a valid start

- **WHEN** an author sets a start position on a drivable route section and selects a direction
- **THEN** the generated start scene identifies that position for the selected direction
- **AND** the staging result uses the requested start and direction

#### Scenario: Reject an off-road start

- **WHEN** the requested start position is not on a drivable patch or lies outside the barriers
- **THEN** the editor reports the position and leaves the previous start data unchanged

#### Scenario: Change direction

- **WHEN** an author changes the race direction
- **THEN** the start scene and the selected racing line reflect the new direction
- **AND** both direction files remain available for a race in either direction

### Requirement: Set racing lines

The editor SHALL accept an explicit forward racing line and an optional backward racing line for a generated circuit. Each line SHALL be a closed sequence in route order with one point per generated route slice unless the author supplies a resampled line that the editor can map to slices.

#### Scenario: Set a valid racing line

- **WHEN** an author supplies a line with the expected point count and closed loop
- **THEN** the generated `.lsp` resource contains the supplied points for that direction
- **AND** the line is available to the AI routing layer

#### Scenario: Reject an invalid racing line

- **WHEN** a line is open, has the wrong point count, contains a non-finite point, or leaves the road corridor
- **THEN** the editor reports the offending point index and coordinate
- **AND** the previous line remains unchanged

#### Scenario: Derive the opposite direction

- **WHEN** an author supplies only the forward line and requests generation for both directions
- **THEN** the editor derives the backward line from the route and the supplied forward line
- **AND** both staged direction files remain consistent with the route slice order

### Requirement: Configure generated barriers

The editor SHALL accept barrier configuration for a generated circuit, including side offsets, intentional gaps, and wall materials. The generated EDG SHALL follow the physical road edges and SHALL match the requested gaps and materials.

#### Scenario: Generate configured barriers

- **WHEN** a valid circuit route includes barrier configuration
- **THEN** the staged EDG contains barriers on the requested sides with the requested materials
- **AND** intentional gaps are absent from the generated records

#### Scenario: Reject an invalid barrier configuration

- **WHEN** a barrier offset or gap places a barrier inside the drivable road or outside the supported EDG extent
- **THEN** the editor reports the route section and leaves the package unchanged

### Requirement: Probe a collision contact

The editor SHALL expose a read-only collision probe for a game-space point and optional motion or car-box input. The probe SHALL report the drivable patch and height, the nearest or crossed EDG edge and material, whether an on-road corner suppresses the wall test, whether the push target has a drivable patch, and the resulting contact outcome.

#### Scenario: Report a wall contact

- **WHEN** the probed body corner leaves the drivable road and its segment crosses an EDG record
- **THEN** the probe returns the edge ID, material, contact point, patch flags and height, and that a contact occurs
- **AND** it reports whether the push target is on a drivable patch

#### Scenario: Report a suppressed contact

- **WHEN** a drivable patch lies under the body corner within the height tolerance
- **THEN** the probe reports that the wall test is skipped for that corner
- **AND** it identifies the patch height and surface type

#### Scenario: Report a missing patch at the start of the test segment

- **WHEN** neither the body position nor the backed-off position is on a drivable patch
- **THEN** the probe reports that no wall test is performed
- **AND** it returns the tested segment endpoints

#### Scenario: Report no contact

- **WHEN** no EDG record crosses the tested segment or the normal velocity does not point into the wall
- **THEN** the probe reports no contact
- **AND** it leaves the document unchanged

### Requirement: Change collision edge membership

The editor SHALL support separate append and delete operations on existing EDG data with shared history and staging-only persistence. It SHALL preserve the header, survivor order and untouched record bytes.

#### Scenario: Stage and revert a topology edit

- **WHEN** an author adds and removes edges, stages valid data and undoes both edits
- **THEN** the snapshot contains the edited sequence, the source is unchanged and restaging the reverted sequence recovers the original bytes
- **AND** Redo restores the same sequence and barrier validation still applies
