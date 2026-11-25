# Spec Delta

## ADDED Requirements

### Requirement: Discover placeable track library assets

The editor SHALL list drawable assets from the active track's CRP library with their source tags and display names, and SHALL allow filtering by name or tag. The list SHALL include library assets that are not yet placed in the forward scene.

#### Scenario: List library assets

- **WHEN** the Objects tab is active for a track with a CRP library
- **THEN** the editor offers a searchable asset list with one entry per drawable library asset and its name and source tag
- **AND** assets already present in the forward scene remain available for additional placements

#### Scenario: Filter the asset list

- **WHEN** the user enters part of an asset name or source tag
- **THEN** the editor shows only matching assets and leaves the document and history unchanged

#### Scenario: Browse a long asset list

- **WHEN** the asset list contains more entries than fit in the dialog
- **THEN** the list uses about half of the available window height, shows at least eight complete entries at the default window size, and scrolls
- **AND** the preview and transform fields remain usable without widening the dialog excessively

### Requirement: Preview a selected asset before creation

The creation dialog SHALL show an auto-rotating 3D preview of the selected library asset so the user can inspect it from all sides. The preview SHALL update when the user selects a different asset.

#### Scenario: Preview a selected asset

- **WHEN** the user selects an asset in the creation dialog
- **THEN** the preview area shows that asset's mesh from a view that frames it
- **AND** the mesh rotates continuously while the dialog stays open

#### Scenario: Change the previewed asset

- **WHEN** the user selects another asset in the creation dialog
- **THEN** the preview replaces the previous mesh with the new asset and continues rotating

#### Scenario: Preview is unavailable

- **WHEN** no asset is selected or the selected asset has no drawable preview
- **THEN** the preview area shows an explanatory placeholder and the dialog remains usable

### Requirement: Create a forward scene placement

The editor SHALL create a new SCN placement for a selected library asset in the active track's forward scene at a chosen game-space position and world-axis rotation offset, using the asset's native scale.

#### Scenario: Create from the selected object

- **WHEN** the user opens the creation dialog while an object is selected
- **THEN** the position and rotation fields start from that object's current transform
- **AND** creating places the new object at the submitted transform

#### Scenario: Create without a selection

- **WHEN** the user opens the creation dialog without an object selection
- **THEN** the position starts at the current view target and the rotation starts at zero
- **AND** the new object uses the same library asset and native scale

#### Scenario: Show the created object

- **WHEN** the user creates a valid placement
- **THEN** the new object appears in the viewport and object list, becomes selected, and the inspector shows its transform

#### Scenario: Creation is unavailable

- **WHEN** the active track has no forward scene or no drawable library assets
- **THEN** the editor disables creation and explains why the action is unavailable

### Requirement: Add creation to the shared history

Creating a placement SHALL add one entry to the shared object and camera history. Undo SHALL remove the created placement and Redo SHALL restore it with the same ID and transform.

#### Scenario: Undo and redo creation

- **WHEN** the user creates an object and then invokes Undo and Redo
- **THEN** the object disappears and is restored with the same ID and transform, and each step updates the document revision

#### Scenario: Undo creation before saving

- **WHEN** the user undoes a creation that has not been saved
- **THEN** the document has no pending object change for that placement

#### Scenario: Reject invalid creation input

- **WHEN** the requested asset tag is not placeable or a coordinate is not finite
- **THEN** the editor reports the validation error and leaves the document revision and history unchanged

### Requirement: Save created placements

Save changes SHALL write each created placement as a new GEOM record in the active track's forward scene. Saving after Undo SHALL remove that record while preserving unrelated bytes, line endings, and existing records.

#### Scenario: Save a created placement

- **WHEN** the user saves after creating one or more placements
- **THEN** the forward scene reparses with the new GEOM records, their asset tags, transforms, and native scale
- **AND** existing records and bytes outside the added records remain unchanged

#### Scenario: Undo creation and save

- **WHEN** the user undoes a created placement and saves
- **THEN** the forward scene no longer contains that placement and still contains the other records

#### Scenario: Reopen after saving

- **WHEN** the saved track is opened again
- **THEN** the created placements are listed and rendered with their saved IDs and transforms
