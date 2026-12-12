## MODIFIED Requirements

### Requirement: Open a selected track from a local installation

The editor SHALL discover stock tracks with matching CRP, FSH, ENV, MAP, and camera scene files. It SHALL open the first available track after discovery or any activated track entry, subject to confirmation for unsaved edits. It SHALL display geometry, installed surface textures and available cameras in a navigable 3D view, shading surfaces without a usable texture and reporting unresolved texture references.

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


## ADDED Requirements

### Requirement: Discover installed Track Loader packages

The editor SHALL discover schema 1 Track Loader packages under the selected installation's `CustomTracks` directory and read their resources using the manifest's declared filenames.

#### Scenario: Open a loader package from the installation

- **WHEN** the selected installation contains a valid schema 1 loader package
- **THEN** the package's track ID appears alongside the stock IDs and can be opened in the viewport
- **AND** the editor reads and saves the applicable resources using the filenames in the manifest
- **AND** a missing optional camera scene leaves the camera list empty

#### Scenario: A loader package cannot be read

- **WHEN** a package has a malformed manifest, a missing resource or an identity collision
- **THEN** the editor reports or skips that package and continues discovering unrelated tracks
