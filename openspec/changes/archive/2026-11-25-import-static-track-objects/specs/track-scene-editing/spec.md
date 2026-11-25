# Track Scene Editing Delta

## ADDED Requirements

### Requirement: Preview a static model import

The Objects panel SHALL accept a self-contained glTF 2.0 binary file for inspection and display its geometry, dimensions, pivot, materials, and conversion diagnostics before import. A supported model SHALL consist of static triangle geometry from one scene with opaque materials and at most one UV set used for base color.

#### Scenario: Inspect a supported model

- **WHEN** a user selects a supported GLB
- **THEN** the preview shows the model with its proposed material bindings and shows its dimensions and pivot in game coordinates
- **AND** inspection leaves the document and history intact

#### Scenario: An input does not fit the supported profile

- **WHEN** an input is malformed, requires an external resource, exceeds an import limit, or uses an unsupported required feature
- **THEN** inspection reports a diagnostic and prevents import
- **AND** supported files with omitted optional material channels receive a diagnostic that identifies the channels

### Requirement: Bind base-color textures for imported models

The editor SHALL support opaque base color and embedded static PNG or JPEG base-color images. It SHALL allocate a distinct FSH name for each new image used by the imported asset and generate mip levels. It SHALL allow a user to bind a compatible existing track texture explicitly.

#### Scenario: Import an embedded image

- **WHEN** a material uses a supported embedded base-color image
- **THEN** the asset references a new FSH entry with a free four-character name and valid mip levels
- **AND** existing FSH entries and their material references are preserved

#### Scenario: Reuse a track texture

- **WHEN** the user chooses an existing compatible track texture for a material
- **THEN** the new material references that entry and the import preserves its image data

### Requirement: Import and place a reusable static asset

The editor SHALL import one reusable library asset and create its first decorative placement in the active forward scene as one undoable edit. The asset SHALL be available for subsequent placement through the existing library controls.

#### Scenario: Import and place a model

- **WHEN** the active forward scene is editable and the inspected model and placement are valid
- **THEN** the new placement is selected and visible in the viewport and object list
- **AND** the asset appears in the library and imported textures appear in the object inspector

#### Scenario: Undo and redo the import

- **WHEN** the import is undone and then redone
- **THEN** Undo removes the asset, its new texture entries, and the placement from the active state
- **AND** Redo restores the same asset tag, texture names, and placement ID with the original input file unavailable

### Requirement: Stage imported objects as a complete track snapshot

The editor SHALL export import-dependent CRP, FSH, and forward SCN edits as one validated snapshot outside the source installation. In-place saving SHALL exclude pending imports and edits that depend on them.

#### Scenario: Export and reopen a staged import

- **WHEN** a user exports the current import state to staging and opens an isolated game-data copy with that snapshot installed
- **THEN** the imported asset resolves to its own mesh and materials, its placements retain their transforms, and its textures decode from the staged FSH
- **AND** the original installation and previously exported snapshots remain intact

#### Scenario: A snapshot cannot be prepared or published

- **WHEN** validation or publication of any snapshot resource fails
- **THEN** the editor reports the failure, publishes no incomplete snapshot, and retains the edits for retry

#### Scenario: Undo and export again

- **WHEN** the user undoes an import and exports a new snapshot
- **THEN** the new snapshot reflects the current document, and the previously exported snapshot still contains the imported asset

## MODIFIED Requirements

### Requirement: Save changed track resources in place

The editor SHALL save changes to the active track's camera, forward scene, geometry, and texture resources that are independent of pending static model imports in one action at their existing paths in the installation from which the track was opened. The editor SHALL compare the current state eligible for in-place saving with each resource's last successfully saved state, using the loaded state until the first save.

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

#### Scenario: Save unrelated edits while an import is pending

- **WHEN** the user invokes in-place saving with both independent and pending import-dependent edits
- **THEN** the editor saves the independent edits
- **AND** the editor reports the import-dependent edits as available for staging
