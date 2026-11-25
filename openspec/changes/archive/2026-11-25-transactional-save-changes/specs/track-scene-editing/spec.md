# Spec Delta

## MODIFIED Requirements

### Requirement: Save changed track resources in place

The editor SHALL save the active track's camera, forward scene, geometry, texture, and imported-asset changes at their existing paths in the installation from which the track was opened. It SHALL prepare and validate every changed resource, compare it with the state on disk, and publish all changed resources or none.

#### Scenario: Save edits across resource types

- **WHEN** the user invokes Save changes after committing camera, forward scene, track geometry, texture, or import edits through the UI or MCP
- **THEN** the editor prepares the changed camera scene, forward scene, CRP, and FSH together and writes each changed resource under its existing filename in the active track's installation without asking for a destination
- **AND** the editor reports the saved files and leaves unchanged resources untouched
- **AND** a track without a forward scene can save its camera scene, geometry, and FSH

#### Scenario: Save imported objects

- **WHEN** the user invokes Save changes while a static model import and its first placement are pending
- **THEN** the editor writes the new library article, material and texture entries, and forward scene placement in the same transaction
- **AND** the imported object is available after reopening the track without using Stage track
- **AND** the document reports no pending imported changes after a successful save

#### Scenario: Save after an imported object is saved

- **WHEN** the user saves an imported object and later commits an unrelated camera or object edit
- **THEN** Save changes preserves the previously imported article, textures, and placement while writing the later edit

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
- **AND** invoking Save changes persists those differences, including restoration of the originally loaded state or removal of an imported asset

#### Scenario: Save scene edits with texture replacements pending

- **WHEN** the user invokes Save changes with both scene edits and pending texture replacements
- **THEN** the editor saves the changed scene files and the FSH in the same transaction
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
- **THEN** the editor saves both classes of change in one transaction
- **AND** the editor reports the imported edits as saved rather than as available only for staging

### Requirement: Preserve track resources on save failure

The editor SHALL publish all changed resources in one transaction. It SHALL reject the save before writing if any changed resource conflicts with the file on disk, and SHALL restore every replaced resource if publication fails.

#### Scenario: A resource cannot be replaced

- **WHEN** preparation or replacement of any changed track resource fails
- **THEN** the editor reports the affected file and leaves every previous complete resource intact
- **AND** no changed file is reported as saved
- **AND** the editor keeps the changes available for retry

#### Scenario: The file on disk changed outside the editor

- **WHEN** a changed resource on disk differs from the version the editor loaded or last saved
- **THEN** the editor reports the conflict, writes no resource in the transaction, and preserves the file on disk
- **AND** the same conflict repeats until the external file or the in-memory change is resolved

#### Scenario: Publication fails after replacing one file

- **WHEN** one resource has already been replaced and replacing a later resource fails
- **THEN** the editor restores the previously replaced resource from its backup
- **AND** the editor reports that the installation was left unchanged

### Requirement: Stage imported objects as a complete track snapshot

The editor SHALL export the current CRP, FSH, and forward SCN state, including imported assets and their placements, as one validated snapshot outside the source installation. Staging SHALL remain available independently of in-place saving and SHALL NOT mark pending changes as saved.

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

#### Scenario: Stage before saving in place

- **WHEN** the user stages pending imported changes without invoking Save changes
- **THEN** the staged snapshot contains those changes and the document still reports them as unsaved
- **AND** Save changes remains available

#### Scenario: Stage after saving in place

- **WHEN** the user saves imported changes in place and then stages the track
- **THEN** the snapshot contains the same current resources and the source installation is not changed by staging
- **AND** the document remains saved after staging

## ADDED Requirements

### Requirement: Recover an interrupted save

The editor SHALL keep a durable save journal and backups until a save transaction completes. On opening a track, it SHALL restore the previous complete resource set if an interrupted transaction is found and report that recovery.

#### Scenario: Recover after an interrupted save

- **WHEN** the editor starts with a save journal left by an interrupted transaction
- **THEN** it restores each backed-up resource over the partially published state before reading the track
- **AND** it reports that the previous complete resources were restored
- **AND** the track opens from a state that was complete before the interrupted save

#### Scenario: Complete a successful save

- **WHEN** every changed resource is published successfully
- **THEN** the editor removes the journal and backups before reporting success
- **AND** reopening the track finds no recovery work

#### Scenario: Recovery cannot complete

- **WHEN** restoring a backed-up resource fails
- **THEN** the editor reports the affected file and refuses to open the track
- **AND** it preserves the journal, backups, and current files for manual recovery

