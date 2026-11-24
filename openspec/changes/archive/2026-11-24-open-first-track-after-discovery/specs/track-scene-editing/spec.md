## MODIFIED Requirements

### Requirement: Open a selected track from a local installation

The editor SHALL discover tracks with matching CRP, FSH, ENV, MAP, and camera scene files in the selected PC game installation. It SHALL open the first available track after discovery or any track whose list entry is activated, subject to replacement confirmation for unsaved edits. It SHALL display the track's geometry, installed surface textures, and cameras in a navigable 3D view, shading surfaces without a usable texture and reporting unresolved texture references.

#### Scenario: Load the installed track

- **WHEN** the user selects an installation with editable tracks
- **THEN** the editor lists the available track IDs in sorted order and opens the first track in that order
- **AND** the opened track shows its road, terrain, and scenery textures, editable camera markers, and viewport controls

#### Scenario: Switch to another track

- **WHEN** the user activates another track entry while the active document has no unsaved edits
- **THEN** the menu closes and the editor opens a fresh document and history for the chosen track
- **AND** saves use the chosen track's resource filenames

#### Scenario: Confirm replacement

- **WHEN** the user activates a track entry while the active document has unsaved edits
- **THEN** the editor identifies the requested track in the replacement confirmation and keeps the current document active until confirmation
- **AND** confirming opens a fresh document and history for the requested track
- **AND** saves use the requested track's resource filenames

#### Scenario: Confirm replacement after discovery

- **WHEN** the user selects another installation while the active document has unsaved edits
- **THEN** the editor identifies the first available track of that installation in the replacement confirmation and keeps the current document active until confirmation
- **AND** confirming opens the first available track
- **AND** cancelling preserves the active document and the previously selected installation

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

### Requirement: Select or inspect a track at launch

The CLI SHALL accept an installation and an optional case-insensitive track ID in both open and inspect modes.

#### Scenario: Launch with only an installation

- **WHEN** the user runs open mode with an installation alone
- **THEN** the editor opens the first available track and the track picker shows the available tracks
- **AND** inspect mode with the same argument lists their IDs without opening the editor

#### Scenario: Launch with a track ID

- **WHEN** the user supplies an installed track ID
- **THEN** open mode opens that track and inspect mode reports its geometry and camera counts
- **AND** an unknown ID produces a diagnostic
