## RENAMED Requirements

- FROM: `### Requirement: Open Alps from a local installation`
- TO: `### Requirement: Open a selected track from a local installation`

## MODIFIED Requirements

### Requirement: Open a selected track from a local installation

The editor SHALL discover tracks with matching CRP, FSH, ENV, MAP, and camera scene files in the selected PC game installation and allow the user to select and open one. The editor SHALL display the chosen track's geometry, installed surface textures, and cameras in a navigable 3D view. The editor SHALL shade surfaces without a usable texture and report unresolved texture references.

#### Scenario: Load the installed track

- **WHEN** the user selects an installation with editable tracks
- **THEN** the editor lists the available track IDs in sorted order and waits for the user to open a track
- **AND** the chosen track opens with its road, terrain, and scenery textures, editable camera markers, and viewport controls

#### Scenario: Switch to another track

- **WHEN** the user opens another track and confirms replacement if the current document has applied edits
- **THEN** the editor displays a fresh document and history for the chosen track
- **AND** exports use the chosen track's resource filenames

#### Scenario: Cancel replacement

- **WHEN** the user cancels the replacement confirmation
- **THEN** the editor preserves the active document and history

#### Scenario: Display a textured cutout

- **WHEN** an installed track material uses a texture with a cutout
- **THEN** the cutout shows the geometry behind it

#### Scenario: A material has no usable texture

- **WHEN** a material has no texture or its texture reference cannot be resolved within the loaded resources
- **THEN** the viewport shades that surface and continues to show other textured surfaces and camera markers
- **AND** the editor identifies unresolved texture references with a diagnostic

#### Scenario: Required resource cannot be read

- **WHEN** discovery yields no candidates or opening a candidate fails
- **THEN** the editor reports the reason and preserves any active document

### Requirement: Edit existing scene objects

The editor SHALL list the GEOM placements from the optional forward scene and drawable CRP articles in the loaded track and allow users to select, focus, move, rotate, and delete them. Object edits SHALL share the camera edit history and update the viewport and inspector.

#### Scenario: Transform an existing object

- **WHEN** a user applies a game-space position or world-axis rotation to a selected object
- **THEN** the same object appears at the new position or orientation and retains its original scale

#### Scenario: Delete and restore an existing object

- **WHEN** a user deletes an object and then invokes Undo and Redo
- **THEN** the object disappears, is restored with its original ID and last transform, and disappears again

#### Scenario: Handle invalid or unchanged values

- **WHEN** an edit contains a non-finite value or leaves the placement unchanged
- **THEN** the document revision and edit history are unchanged

## ADDED Requirements

### Requirement: Select or inspect a track at launch

The CLI SHALL accept an installation and an optional case-insensitive track ID in both open and inspect modes.

#### Scenario: Launch with only an installation

- **WHEN** the user runs open mode with an installation alone
- **THEN** the desktop track picker shows the available tracks
- **AND** inspect mode with the same argument lists their IDs without opening the editor

#### Scenario: Launch with a track ID

- **WHEN** the user supplies an installed track ID
- **THEN** open mode opens that track and inspect mode reports its geometry and camera counts
- **AND** an unknown ID produces a diagnostic
