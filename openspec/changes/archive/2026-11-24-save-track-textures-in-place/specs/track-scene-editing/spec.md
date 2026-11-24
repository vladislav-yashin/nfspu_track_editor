# Track scene editing delta

## MODIFIED Requirements

### Requirement: Save changed track resources in place

The editor SHALL save all changed camera, forward scene, geometry, and texture resources of the active track in one action at their existing paths in the installation from which the track was opened. The editor SHALL compare the current state with each resource's last successfully saved state, using the loaded state until the first save.

#### Scenario: Save edits across resource types

- **WHEN** the user invokes Save changes after committing camera, forward scene, track geometry, or texture edits through the UI or MCP
- **THEN** the editor writes each changed resource under its existing filename in the active track's installation without asking for a destination
- **AND** the editor reports the saved files and leaves unchanged resources untouched
- **AND** a track without a forward scene can save its camera scene, geometry, and FSH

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
- **THEN** the editor saves the changed scene files and the FSH in the same action
- **AND** the new texture state remains available for staged export

#### Scenario: Save a shared texture replacement

- **WHEN** the user applies a texture replacement in the inspector or through MCP and invokes Save changes
- **THEN** the editor replaces the active track's FSH, and reopening that installation's track shows the replacement
- **AND** the saved FSH retains its entry names and unrelated entries, and its edited entries decode to the replacement pixels, alpha, and mip levels
- **AND** Undo followed by Save changes restores the previous texture state to disk

#### Scenario: Save the FSH after a staged export

- **WHEN** a texture replacement has been exported to a staging folder and differs from the version in the active installation
- **THEN** Save changes remains available for installing the replacement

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

- **WHEN** the user opens another track while the current textures differ from the version loaded from or last saved to the active installation
- **THEN** the editor asks before discarding the texture edits

#### Scenario: Stage an installed replacement

- **WHEN** the current track FSH has been saved in place and the same texture state has yet to be staged
- **THEN** the user can still export that state to a separate staging folder
- **AND** switching tracks requires no confirmation for texture edits already saved in place
