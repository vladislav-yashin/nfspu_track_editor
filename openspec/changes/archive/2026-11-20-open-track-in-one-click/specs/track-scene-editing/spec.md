## MODIFIED Requirements

### Requirement: Open a selected track from a local installation

The editor SHALL discover tracks with matching CRP, FSH, ENV, MAP, and camera scene files in the selected PC game installation and open a track when its list entry is activated, subject to replacement confirmation for applied edits. The editor SHALL display the chosen track's geometry, installed surface textures, and cameras in a navigable 3D view. The editor SHALL shade surfaces without a usable texture and report unresolved texture references.

#### Scenario: Load the installed track

- **WHEN** the user selects an installation with editable tracks
- **THEN** the editor lists the available track IDs in sorted order and waits for a track entry to be activated
- **AND** activating an entry opens the chosen track with its road, terrain, and scenery textures, editable camera markers, and viewport controls

#### Scenario: Switch to another track

- **WHEN** the user activates another track entry while the active document has no applied edits
- **THEN** the menu closes and the editor opens a fresh document and history for the chosen track
- **AND** exports use the chosen track's resource filenames

#### Scenario: Confirm replacement

- **WHEN** the user activates a track entry while the active document has applied edits
- **THEN** the editor identifies the requested track in the replacement confirmation and keeps the current document active until confirmation
- **AND** confirming opens a fresh document and history for the requested track
- **AND** exports use the requested track's resource filenames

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
