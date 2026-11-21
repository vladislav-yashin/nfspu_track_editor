# Track Scene Editing Delta

## ADDED Requirements

### Requirement: Save changed track resources in place

The editor SHALL save all changed resources of the active track in one action at their existing paths in the installation from which the track was opened. The editor SHALL compare the current state with each resource's last successfully saved state, using the loaded state until the first save.

#### Scenario: Save edits across resource types

- **WHEN** the user invokes Save changes after committing camera, forward scene, or track geometry edits through the UI or MCP
- **THEN** the editor writes each changed resource under its existing filename in the active track's installation without asking for a destination
- **AND** the editor reports the saved files and leaves unchanged resources untouched
- **AND** a track without a forward scene can save its camera scene and geometry

#### Scenario: Browse another installation with a track open

- **WHEN** the user chooses another installation in the track picker and invokes Save changes before opening a track from it
- **THEN** the save targets the installation from which the active track was opened

#### Scenario: Save camera positions

- **WHEN** the editor saves a camera scene with moved cameras
- **THEN** the saved scene reparses with the edited positions and preserves source bytes outside the changed position tokens, including trigger data

#### Scenario: Save transformed or deleted objects

- **WHEN** the editor saves a changed forward scene or track CRP
- **THEN** the saved file reparses with the edited transforms and without drawable geometry for deleted objects
- **AND** the SCN preserves bytes outside changed transform tokens and removed records, and the CRP preserves unrelated articles and their table indices

#### Scenario: Undo after saving

- **WHEN** the user undoes or redoes an edit after saving
- **THEN** the save action reflects any resulting differences from the files last saved
- **AND** invoking Save changes persists those differences, including restoration of the originally loaded state

### Requirement: Preserve track resources on save failure

The editor SHALL replace each changed file only after preparing its complete replacement. The editor SHALL report failures and keep unsuccessful changes available for retry.

#### Scenario: A resource cannot be replaced

- **WHEN** preparation or replacement of a track resource fails
- **THEN** the editor reports the affected file and leaves its previous complete contents intact
- **AND** if another file was already saved, the editor reports that result and excludes that file from a retry while its contents still match the document

#### Scenario: The file on disk changed outside the editor

- **WHEN** a changed resource on disk differs from the version the editor loaded or last saved
- **THEN** the editor reports the conflict and preserves the file on disk

## MODIFIED Requirements

### Requirement: Open a selected track from a local installation

The editor SHALL discover tracks with matching CRP, FSH, ENV, MAP, and camera scene files in the selected PC game installation and open a track when its list entry is activated, subject to replacement confirmation for unsaved edits. The editor SHALL display the chosen track's geometry, installed surface textures, and cameras in a navigable 3D view. The editor SHALL shade surfaces without a usable texture and report unresolved texture references.

#### Scenario: Load the installed track

- **WHEN** the user selects an installation with editable tracks
- **THEN** the editor lists the available track IDs in sorted order and waits for a track entry to be activated
- **AND** activating an entry opens the chosen track with its road, terrain, and scenery textures, editable camera markers, and viewport controls

#### Scenario: Switch to another track

- **WHEN** the user activates another track entry while the active document has no unsaved edits
- **THEN** the menu closes and the editor opens a fresh document and history for the chosen track
- **AND** saves use the chosen track's resource filenames

#### Scenario: Confirm replacement

- **WHEN** the user activates a track entry while the active document has unsaved edits
- **THEN** the editor identifies the requested track in the replacement confirmation and keeps the current document active until confirmation
- **AND** confirming opens a fresh document and history for the requested track
- **AND** saves use the requested track's resource filenames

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

### Requirement: Access track actions and diagnostics from the workspace

The editor SHALL surface the active track and provide direct access to track opening, Undo, Redo, and Save changes. The editor SHALL surface unresolved texture warnings with access to affected texture names and provide access to local MCP controls independently of the selected scene item.

#### Scenario: Choose a different track

- **WHEN** the user chooses a track candidate while another track is open
- **THEN** the displayed active track remains the currently loaded track until the requested track opens successfully

#### Scenario: No changes to save

- **WHEN** no active track has unsaved changes
- **THEN** the Save changes button is disabled

#### Scenario: Inspect workspace diagnostics

- **WHEN** the open track has unresolved texture references
- **THEN** the workspace displays a warning and the user can open the affected names without changing scene selection

#### Scenario: Open the MCP controls

- **WHEN** the user opens the MCP controls from the workspace
- **THEN** the editor shows the current server state and the existing enable, disable, and applicable copy actions independently of the inspector

## REMOVED Requirements

### Requirement: Export a staged camera scene

**Reason:** The desktop workflow saves edited resources directly in the active track's installation.
**Migration:** Use Save changes while editing a separate copy of the installation when isolating replay verification.

### Requirement: Stage object scene and track geometry exports

**Reason:** The same save action covers every changed resource for the active track.
**Migration:** Use Save changes to save edits to the active track's forward SCN and CRP.
