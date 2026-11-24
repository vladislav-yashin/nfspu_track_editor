# Track scene editing delta

## ADDED Requirements

### Requirement: Replace a shared track texture from the object inspector

The object inspector SHALL list the track FSH textures used by the selected object's rendered surfaces and accept a PNG with the original dimensions for any listed entry. A replacement SHALL update every surface using the same entry and produce one edit in the shared document history.

#### Scenario: Replace a texture shared by scene objects

- **WHEN** the user selects a drawable CRP article or SCN placement and imports a valid PNG for one of its listed textures
- **THEN** the viewport shows the replacement on every surface using that FSH entry, including surfaces of other objects
- **AND** other texture entries, UV mapping, material addressing, and material render settings are preserved
- **AND** the inspector identifies the replaced entry and explains that the replacement affects every surface using it

#### Scenario: Undo or redo a replacement

- **WHEN** the user undoes or redoes a replacement from the inspector or MCP
- **THEN** every affected surface shows the previous or next image, respectively, and the inspector reflects the resulting state
- **AND** subsequent previews and exports work when the original PNG file is moved or removed

#### Scenario: Reject an invalid replacement

- **WHEN** a user cancels the picker or supplies unreadable, oversized, malformed, or wrong-size PNG input
- **THEN** the active image, document revision, and edit history are preserved
- **AND** an invalid input produces a diagnostic

#### Scenario: Handle an object without a replaceable texture

- **WHEN** a selected object has no resolved, unambiguous texture in the active track's FSH
- **THEN** the inspector indicates that no track texture on that object can be replaced

### Requirement: Export track texture replacements for staging

The editor SHALL provide an explicit texture export action that creates a separate staging snapshot containing the active track FSH at its original relative path. The export SHALL preserve the FSH entry names and unrelated entries and SHALL leave the source installation files intact.

#### Scenario: Export the current textures

- **WHEN** the user exports with one or more pending replacements
- **THEN** the editor reports a staged FSH that reloads with the replacement pixels, alpha, and valid mip levels
- **AND** the original track resources and any previously exported snapshot remain intact

#### Scenario: Undo after exporting

- **WHEN** the user undoes an exported replacement and exports again
- **THEN** the new staging snapshot reflects the restored texture and the older snapshot remains usable

#### Scenario: Handle an unsuccessful export

- **WHEN** the chosen location is inside the source installation or preparing or publishing the FSH fails
- **THEN** the editor reports the failure, leaves the replacements available for retry, and publishes no incomplete FSH

#### Scenario: Switch tracks with pending texture edits

- **WHEN** the user opens another track while the current textures differ from the loaded or most recently exported state
- **THEN** the editor asks before discarding the texture edits

## MODIFIED Requirements

### Requirement: Save changed track resources in place

The editor SHALL save all changed camera, forward scene, and geometry resources of the active track in one action at their existing paths in the installation from which the track was opened. The editor SHALL compare the current state with each resource's last successfully saved state, using the loaded state until the first save.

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

#### Scenario: Save scene edits with texture replacements pending

- **WHEN** the user invokes Save changes with both scene edits and pending texture replacements
- **THEN** the scene edits follow the existing save workflow and the texture replacements remain available for staged export
