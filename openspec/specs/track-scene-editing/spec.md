# track-scene-editing Specification

## Purpose

Track authors can inspect the cameras of a locally installed track, edit their positions, and export a scene for replay verification in OpenUnleashed.

## Requirements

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

### Requirement: Edit camera positions with shared history

The editor SHALL let the user change a selected camera's position and undo or redo committed camera edits from either the UI or MCP.

#### Scenario: Move a camera manually

- **WHEN** the user commits a valid position for the selected camera
- **THEN** the marker and position display update and the change can be undone and redone

#### Scenario: Undo an agent edit

- **WHEN** the latest committed edit came from MCP and the user invokes Undo
- **THEN** the previous position is restored in the viewport and inspector

#### Scenario: Reject invalid coordinates

- **WHEN** a requested position has a non-finite component or cannot be represented in the scene format
- **THEN** the editor reports the validation error and leaves the position and undo history unchanged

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

### Requirement: Select an object by its rendered geometry

The editor SHALL select an object when the user left-clicks that object's rendered mesh in the viewport while the Objects tab is active. It SHALL keep the viewport and object-list selection in sync.

#### Scenario: Click a visible mesh

- **WHEN** the Objects tab is active and the user left-clicks a rendered object mesh without activating a gizmo handle
- **THEN** that object becomes the selected object and the document content is unchanged

#### Scenario: Overlapping meshes

- **WHEN** several objects render under the same pointer position
- **THEN** the editor selects the object whose mesh is nearest along the view ray

#### Scenario: Click empty space

- **WHEN** the user left-clicks a viewport position that no object mesh covers
- **THEN** the selection is cleared and the document content is unchanged

### Requirement: Highlight the selected object's visible geometry

In Objects mode the main 3D viewport SHALL tint the visible surfaces of the currently selected placement in the active theme's accent colour. The tint SHALL follow the displayed transform and preserve surface detail, depth occlusion and texture cutouts. Selection feedback SHALL be transient and limited to the main scene viewport.

#### Scenario: Select between placements sharing a mesh

- **WHEN** the user selects one placement in the object list and then clicks another visible placement of the same mesh in the viewport
- **THEN** after each selection only the placement identified by the inspector is tinted, across all its drawable parts
- **AND** selection alone preserves the document revision, dirty state and undo history

#### Scenario: Inspect a partially occluded object

- **WHEN** the selected object has textured and untextured surfaces, a texture cutout and a portion hidden behind another object
- **THEN** visible solid surfaces show the tint and retain their shading and texture detail where present
- **AND** the cutout reveals the scene behind it and the occluding object retains its own appearance

#### Scenario: Preview a transform

- **WHEN** the user moves or rotates the selected object with a gizmo
- **THEN** the tint follows its displayed geometry throughout the drag and at its final position after commit or cancellation
- **AND** other members of a model group keep their ordinary appearance even when they move with the selection

#### Scenario: Change or clear the selection context

- **WHEN** the user leaves Objects mode, clears the selection, or deletes the selected placement
- **THEN** the previous placement's tint disappears
- **AND** on returning to Objects mode the viewport highlights only the current selection, if one exists

### Requirement: Transform an object with viewport handles

The editor SHALL offer a Move mode with three world-axis arrow handles and a Rotate mode with three world-axis ring handles for the selected object. A completed handle drag SHALL produce one undoable object edit.

#### Scenario: Move along one axis

- **WHEN** the user drags a Move axis handle past the activation threshold and releases it
- **THEN** the object's position changes only along that world axis and one move edit appears in the shared undo history

#### Scenario: Rotate around one axis

- **WHEN** the user drags a Rotate ring handle past the activation threshold and releases it
- **THEN** the object's rotation offset changes around that world axis and one rotation edit appears in the shared undo history

#### Scenario: Preview during a drag

- **WHEN** an axis or ring drag is active
- **THEN** the viewport shows the object and handle at the pending transform while the document revision and history stay unchanged

#### Scenario: Cancel or interrupt a drag

- **WHEN** the user presses Escape, changes the selection or tab, or the document revision changes during a drag
- **THEN** the pending transform is discarded, the object keeps its committed transform, and no edit is recorded

### Requirement: Delete an object with confirmation

The editor SHALL provide a viewport delete handle for the selected object and SHALL require explicit confirmation before removing it.

#### Scenario: Request deletion

- **WHEN** the user clicks the delete handle
- **THEN** the editor shows a confirmation dialog with the object's name and leaves the document unchanged until the user confirms

#### Scenario: Confirm deletion

- **WHEN** the user confirms deletion in the dialog
- **THEN** the object disappears, one delete edit is recorded, and Undo restores the object with its original ID and last transform

#### Scenario: Cancel deletion

- **WHEN** the user cancels the confirmation dialog
- **THEN** the object remains visible and the revision and edit history are unchanged

### Requirement: Guard against accidental object changes

The editor SHALL change an object only through an explicit gizmo handle, an inspector action, or an MCP request. Viewport navigation, selection clicks, and short or interrupted drags SHALL NOT modify the object.

#### Scenario: Navigate over an object

- **WHEN** the user moves with WASD or turns with a right-button drag while the pointer is over a selected object
- **THEN** the view changes and the object's transform and the document revision stay unchanged

#### Scenario: Drag below the threshold

- **WHEN** the user presses a gizmo handle and releases it without moving beyond the activation threshold
- **THEN** no edit is recorded and the object keeps its committed transform

#### Scenario: Drag the object body

- **WHEN** the user left-drags an object's rendered mesh instead of a gizmo handle
- **THEN** the object may become selected but its transform does not change

### Requirement: Navigate the viewport with WASD and mouse look

The editor SHALL move the viewport camera with WASD and turn it from its current position while the user drags with the right mouse button. The wheel and middle mouse button SHALL have no viewport navigation action.

#### Scenario: Move while looking around

- **WHEN** the user holds W or S with the pointer over the 3D view or while right-dragging from it
- **THEN** the viewport camera moves continuously forward or backward along the current view direction
- **AND** A and D strafe left and right at the same speed, including when combined with forward or backward motion

#### Scenario: Turn in place

- **WHEN** the user drags with the right mouse button and no movement keys are held
- **THEN** the viewing direction changes while the viewport camera stays in place

#### Scenario: Protect other interactions

- **WHEN** a text field has focus, the editor window loses focus, or a gizmo drag is in progress
- **THEN** holding WASD does not move the camera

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

### Requirement: Launch the Windows editor without creating a console

The Windows executable SHALL open the graphical editor without creating a console window and SHALL support standard output and error when inspection runs from the terminal.

#### Scenario: Open the executable in Windows

- **WHEN** the user opens the editor executable without arguments from Windows Explorer
- **THEN** the editor window opens without a separate console window

#### Scenario: Inspect a track from a terminal

- **WHEN** the user runs the documented inspection command from a Windows terminal
- **THEN** inspection results go to standard output and diagnostics go to standard error

### Requirement: Navigate the active track from a scene list

The editor SHALL provide a scene list alongside the 3D viewport with explicit Objects and Cameras modes. The list SHALL present Objects before Cameras and SHALL open in Objects mode. The list SHALL use the available panel height and reflect the selection for the active mode. Object rows SHALL show the name as the primary label and identify the source and ID. The Objects mode SHALL retain filtering by name or ID.

#### Scenario: Open the scene list

- **WHEN** the editor shows the scene list
- **THEN** the Objects mode is active and its label precedes the Cameras label
- **AND** the Objects mode lists the active track's objects, or an empty list when no track is open

#### Scenario: Find and focus a track object

- **WHEN** the user filters Objects by name or ID, selects a matching row, and invokes Focus
- **THEN** the row is selected, the inspector identifies the same object, and the viewport focuses on its position
- **AND** the document and edit history remain unchanged

#### Scenario: Select from the viewport

- **WHEN** the user selects a camera marker in Cameras mode or an object mesh in Objects mode
- **THEN** the inspector displays the selected item and its row is marked selected if the row matches the active list filter
- **AND** any active object filter stays in effect

### Requirement: Edit selected properties alongside the viewport

The editor SHALL provide a dedicated inspector for the active selection and place Focus and the applicable Move and Rotate controls near the viewport. The inspector SHALL identify position as game-space XYZ and object rotation as world-axis offsets in degrees from import. The editor SHALL support precise property editing at its minimum supported window size.

#### Scenario: Edit an object in the wide workspace

- **WHEN** the user selects an object and applies a valid changed coordinate in the inspector
- **THEN** the scene list, viewport, and inspector remain visible together and reflect the same object
- **AND** the change creates one entry in the shared undo history

#### Scenario: Edit at the minimum window size

- **WHEN** the user selects an item at the minimum supported window size and opens the compact inspector
- **THEN** the user can read, edit, and apply the item's fields while part of the viewport remains visible
- **AND** closing the inspector restores the viewport area without clearing selection or changing the document

#### Scenario: Interact with a workspace control over the viewport

- **WHEN** the user clicks an inspector or tool control that overlaps the viewport
- **THEN** the click is handled by that control without selecting scene geometry or starting a gizmo drag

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

### Requirement: Replace a shared track texture from the object inspector

The object inspector SHALL list the track FSH textures used by the selected object's rendered surfaces and accept a PNG at the original dimensions or larger with the same aspect ratio for any listed entry. A replacement SHALL update every surface using the same entry and produce one edit in the shared document history.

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

- **WHEN** a user cancels the picker or supplies unreadable, oversized, malformed, animated, smaller, or differently proportioned PNG input
- **THEN** the active image, document revision, and edit history are preserved
- **AND** an invalid input produces a diagnostic

#### Scenario: Handle an object without a replaceable texture

- **WHEN** a selected object has no resolved, unambiguous texture in the active track's FSH
- **THEN** the inspector indicates that no track texture on that object can be replaced

#### Scenario: Import a higher-resolution texture

- **WHEN** the user imports a supported PNG that is larger than the original at the same aspect ratio
- **THEN** the inspector and its preview show the replacement at its imported dimensions
- **AND** Undo and Redo restore the corresponding image and dimensions
- **AND** saving or exporting the FSH and reopening it preserves the replacement dimensions and regenerated mipmaps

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

### Requirement: Preview a selected object's track textures

The object inspector SHALL show a thumbnail for each listed texture in both workspace layouts. Activating a thumbnail SHALL open a larger preview of the current image. Both views SHALL preserve the image's aspect ratio and show alpha over a checkerboard.

#### Scenario: Identify a texture before replacement

- **WHEN** the user selects a CRP article or SCN placement with a listed texture
- **THEN** the inspector displays its thumbnail, name, and pixel dimensions with the existing replacement action
- **AND** the user can open and close the larger preview without changing the scene selection or edit history

#### Scenario: Follow the current texture state

- **WHEN** a listed texture is replaced through the inspector or MCP, undone, or redone
- **THEN** its thumbnail and any open preview reflect the current image and replacement status

#### Scenario: Change the selection or track

- **WHEN** the selected object changes, disappears, or the user opens another track
- **THEN** the inspector shows only the textures of the current selection and dismisses any preview associated with the previous selection
- **AND** an object without a replaceable track texture retains its empty-state message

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

### Requirement: Preview a static model import

The editor SHALL accept a self-contained glTF 2.0 binary file by local path or provided bytes for inspection and display its geometry, scene bounds, dimensions, pivot, vertex and triangle counts, materials, alpha modes, and conversion diagnostics before import. A supported model SHALL consist of static triangle geometry from one scene with at most one UV set used for base color.

#### Scenario: Inspect a supported model

- **WHEN** a user selects a supported GLB by local path or provided bytes
- **THEN** the preview shows the model with its proposed material bindings, scene bounds, triangle and vertex counts, dimensions, and pivot in game coordinates
- **AND** the preview states the coordinate conversion and that node transforms are baked
- **AND** inspection leaves the document and history intact

#### Scenario: An input does not fit the supported profile

- **WHEN** an input is malformed, requires an external resource, exceeds an import or memory limit, or uses an unsupported required feature
- **THEN** inspection reports a diagnostic and prevents import
- **AND** supported files with omitted optional material channels receive a diagnostic that identifies the channels

### Requirement: Bind base-color textures for imported models

The editor SHALL support base-color and embedded static PNG or JPEG base-color images for opaque and alpha-mask materials. It SHALL allocate one FSH name for each new image used by an import operation and generate mip levels. It SHALL allow a user to bind a compatible existing track texture explicitly.

#### Scenario: Import an embedded image

- **WHEN** a material uses a supported embedded base-color image
- **THEN** the asset references a new FSH entry with a free four-character name and valid mip levels
- **AND** existing FSH entries and their material references are preserved
- **AND** image alpha is preserved for an alpha-mask material

#### Scenario: Reuse a track texture

- **WHEN** the user chooses an existing compatible track texture for a material
- **THEN** the new material references that entry and the import preserves its image data

#### Scenario: Reuse an image across split groups

- **WHEN** an automatically split model uses the same embedded image in more than one group
- **THEN** every group references the same FSH entry
- **AND** the import allocates no duplicate texture entry for that image

### Requirement: Import and place a reusable static asset

The editor SHALL import one or more reusable library assets for a supported model and create their decorative placements in the active forward scene as one undoable edit. The assets SHALL be available for subsequent placement through the existing library controls.

#### Scenario: Import and place a model

- **WHEN** the active forward scene is editable and the inspected model and placement are valid
- **THEN** the new placement or placements are selected and visible in the viewport and object list
- **AND** the asset or assets appear in the library and imported textures appear in the object inspector

#### Scenario: Undo and redo the import

- **WHEN** the import is undone and then redone
- **THEN** Undo removes every asset, new texture entry, and placement created by that import from the active state
- **AND** Redo restores the same asset tags, texture names, and placement IDs with the original input file unavailable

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

### Requirement: Inspect track collision edges

The editor SHALL expose the active track's existing EDG collision edges in a toggleable viewport overlay. Selecting an edge SHALL show its ordered endpoints, direction, and effective wall material.

#### Scenario: Inspect a standard edge

- **WHEN** the user enables the overlay and selects an edge
- **THEN** the editor highlights the edge and shows both endpoints and the material used by the physics loader
- **AND** the overlay distinguishes the first endpoint from the second

#### Scenario: Inspect edges altered by the physics loader

- **WHEN** the file contains records that the physics loader collapses or filters out
- **THEN** the editor identifies those records and shows their effective status
- **AND** collapsed edges are drawn at their effective coordinates

#### Scenario: Open a track without an edge file

- **WHEN** the active track has no EDG resource
- **THEN** the editor indicates that collision edges are unavailable and the other track editing controls remain usable

### Requirement: Edit existing track collision edges

The editor SHALL let the user apply endpoint coordinates and wall material changes to an existing EDG record through the shared document history.

#### Scenario: Apply, undo, and redo an edge edit

- **WHEN** the user applies a valid change to an edge's endpoints or material
- **THEN** the overlay and inspector reflect the result and the change creates one Undo step
- **AND** Undo restores the previous edge and Redo reapplies the edit

#### Scenario: Reject invalid endpoint changes

- **WHEN** edited endpoints would be non-finite, degenerate in XZ, or collapsed by the physics loader
- **THEN** the editor explains the invalid geometry and keeps the document and history intact

### Requirement: Stage track collision edges

The editor SHALL include an existing track's current EDG resource in a validated snapshot exported through **Stage track…** outside the source installation. The staged file SHALL preserve the source filename, header, record order, and bytes outside edited fields.

#### Scenario: Stage an edge snapshot

- **WHEN** the user stages a track that has an EDG resource
- **THEN** the snapshot includes the current EDG at its game-relative path even when there is no editable forward scene
- **AND** staging preserves the source installation and all earlier snapshots

#### Scenario: Preserve original record bytes

- **WHEN** the user stages an untouched EDG or undoes all edge edits and stages again
- **THEN** the staged EDG is byte-for-byte identical to the source EDG
- **AND** legacy records remain present in their original positions

#### Scenario: Stage a material-only edit

- **WHEN** the user changes only the wall material of one record and stages the track
- **THEN** the edited EDG differs from the source only at the low byte of that record's material field

#### Scenario: Retain and protect staging-only edits

- **WHEN** the user has collision edge edits in the active document
- **THEN** **Save changes** leaves the source EDG untouched
- **AND** switching tracks with edge edits that differ from the source requires confirmation, including after staging

#### Scenario: Snapshot preparation fails

- **WHEN** EDG validation or publication of a track snapshot fails
- **THEN** the editor reports the failure, publishes no incomplete snapshot, and retains the edits for retry

### Requirement: Partition a large model for import

The editor SHALL partition a model that exceeds a per-asset import budget into the fewest groups that each satisfy the vertex, triangle-corner, part, material, and texture budgets, while preserving material assignments, UV coordinates, and the model's world placement.

#### Scenario: Plan a split import

- **WHEN** a user inspects a model that exceeds one or more per-asset budgets
- **THEN** the preview reports each proposed group with its bounds, vertex count, triangle count, materials, and texture usage
- **AND** the preview reports why the model cannot be imported as one asset

#### Scenario: Import every group together

- **WHEN** the user imports a split model
- **THEN** the editor creates every group in one edit with the same source-to-game transform
- **AND** the placed groups reproduce the inspected model without a gap, duplicate offset, or independent pivot
- **AND** one Undo step removes all groups

#### Scenario: Keep split groups aligned

- **WHEN** the user moves or rotates one placement from a split import
- **THEN** the editor identifies the placement as part of a model group
- **AND** the group transform changes without changing the relative offsets of its parts

### Requirement: Preserve alpha-mask visuals

The editor SHALL keep OPAQUE, MASK and BLEND as distinct imported modes. It SHALL preserve a mask's image alpha and select a compatible cutout profile. It SHALL preserve a blended image's continuous alpha and select an evidenced straight-alpha profile, or reject the operation without editing the document. The editor SHALL indicate that the target renderer may impose an alpha threshold, depth writes and its own ordering.

#### Scenario: Import a cutout material

- **WHEN** a supported material uses alpha-mask mode and a compatible track cutout material exists
- **THEN** the imported asset preserves the texture alpha and renders with cutout behavior
- **AND** staged geometry and textures continue to show the cutout after reopening

#### Scenario: Reject an unsupported blend material

- **WHEN** a material requests BLEND and the active track has no compatible straight-alpha state and unambiguous streams
- **THEN** the editor rejects the import without changing the document, rather than silently forcing a cutout or opaque surface

#### Scenario: Preview an imported blend

- **WHEN** rendering a material with BLEND
- **THEN** the preview composites its straight alpha after solid surfaces without writing translucent fragments into the depth buffer
- **AND** a double-sided pair does not double the opacity

#### Scenario: Stage a blend without native examples

- **WHEN** a straight-alpha template is declared but has not been used by native primitives
- **THEN** the editor requires unambiguous native stream evidence for its own keys and rejects incompatible blend state or unsupported bindings
- **AND** emitted materials preserve the appropriate texture and method, without manufacturing a diffuse slot

#### Scenario: Share image data safely

- **WHEN** the same source image is used by opaque and blended surfaces
- **THEN** a forced opaque alpha does not erase the blended alpha
- **AND** the additional retained pixels count towards the existing mip budgets

### Requirement: Keep imported visuals separate from physical road data

An imported GLB SHALL remain decorative visual data. It SHALL NOT create or replace drivable collision surfaces, barriers, start data, or racing lines.

#### Scenario: Import a visual road model

- **WHEN** a user imports GLB sections for a generated circuit
- **THEN** the imported geometry is placed as visual assets
- **AND** the circuit's generated road, collision, barriers, start data, and racing lines remain unchanged

### Requirement: Use one FSH serialization for saving and staging

In-place saving and staging SHALL produce the same FSH entry names, dimensions, pixels, alpha, and mip data for the same document state. Neither path SHALL reduce a texture's dimensions unless the user explicitly replaces that texture with a smaller image.

#### Scenario: Save and stage the same texture state

- **WHEN** the user saves a track in place and stages the same unchanged document state
- **THEN** both FSH files contain the same entries with the same dimensions and pixels

#### Scenario: Stage a pending import

- **WHEN** an imported asset has a 1024×1024 embedded texture and the user stages without saving first
- **THEN** the staged FSH keeps that entry at 1024×1024
- **AND** saving the same state later produces the same texture entry

### Requirement: Regenerate replacement mip levels from the output dimensions

When a texture replacement changes the image dimensions, the editor SHALL rebuild a complete mip chain for the new dimensions. It SHALL NOT inherit the previous entry's mip-level count.

#### Scenario: Replace a small texture with a larger one

- **WHEN** the user replaces a 64×64 texture with a 256×256 PNG at the same aspect ratio
- **THEN** the saved and exported FSH entry is 256×256 with a mip chain generated for 256×256
- **AND** Save changes and stage both serialize the regenerated chain

#### Scenario: Preserve the original chain for an untouched entry

- **WHEN** no replacement is pending for an entry
- **THEN** saving or staging preserves the entry's original dimensions and mip chain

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

### Requirement: Resolve unused declared cutouts from verified stream semantics

The editor SHALL accept a declared cutout template without native draws only when the track's directly verified bindings unambiguously identify its required position and texture keys. The editor SHALL retain the cutout method and its alpha data and reject partial, contradictory or ambiguous evidence.

#### Scenario: Stage the first masked object on a generated circuit

- **WHEN** a track's verified road streams identify the required keys and the declared cutout method has those keys but no draws
- **THEN** the first masked object uses the cutout method's own slots and stages without an unbound diffuse stream

#### Scenario: Reject ambiguous or incomplete bindings

- **WHEN** a required key cannot be identified uniquely, or the target has contradictory native evidence
- **THEN** staging fails with a stream diagnostic instead of guessing slots

### Requirement: Author the pre-race flythrough independently

The editor SHALL let authors create and edit the camera movement played before a race without changing existing replay cameras or grid placement. Committed flythrough changes SHALL participate in editor history.

#### Scenario: Author and undo a flythrough

- **WHEN** an author creates or changes a supported flythrough
- **THEN** the editor validates and stores the change
- **AND** undo restores the previously authored state without changing replay cameras or starting positions

### Requirement: Author the opening flythrough via MCP

MCP SHALL report native opening shot slots and car-local key data for the
active document. It SHALL provide creation, targeted editing and resetting with
the same document history and export behavior as the editor. A stale revision
or invalid edit SHALL leave the document unchanged.

#### Scenario: Create, inspect, and reset a new opening shot

- **GIVEN** an active track without an opening shot and its current revision
- **WHEN** an MCP client creates a shot and inspects its slot
- **THEN** it receives the committed revision, duration and indexed pose keys
- **AND** resetting the slot removes the new shot in one undoable edit
- **AND** resetting an inherited slot instead restores its original shot

### Requirement: Locate new flythroughs in the stock PC runtime

A created opening shot SHALL be placed in the native unsigned-tag ordering of
the non-article CRP root siblings, before greater tags, without reordering
unchanged siblings or altering their payloads. The camera entries SHALL be
discoverable by the PC runtime's binary lookup.

#### Scenario: Add an opening shot to a track with simulation and materials

- **GIVEN** a track with no opening shot and with existing render and simulation resources
- **WHEN** an author stages an opening shot
- **THEN** the PC root table lookup finds the opening camera entry
- **AND** existing entries keep their relative order and resolve to the original payloads

### Requirement: Preserve tracks without flythrough edits

The editor SHALL preserve unedited flythrough resources and SHALL NOT create a flythrough automatically when opening or exporting a track.

#### Scenario: Export a track without flythrough changes

- **WHEN** a track is exported without edits to its flythrough
- **THEN** existing flythrough data is preserved unchanged
- **AND** an absent flythrough stays absent

### Requirement: Place verified native knockable props

The editor SHALL let authors preview, place and edit verified stock knockable props. MCP SHALL expose the same eligible assets and revision-guarded placement. Placement and subsequent transform or deletion SHALL use normal editor history.

#### Scenario: Stage a native traffic cone

- **GIVEN** a track and an eligible native traffic-cone asset
- **WHEN** an author places the cone and stages the track
- **THEN** the placement and required native behavior data are exported
- **AND** the placement is not added to accelerated static geometry or fixed road collision

#### Scenario: Stage multiple placements of one native prop

- **GIVEN** multiple new placements of the same verified prop
- **WHEN** the track is staged
- **THEN** a single matching native collision library article is used for all placements
- **AND** an existing compatible library article is preserved
- **AND** an incompatible or ambiguous existing library is rejected without modifying it

#### Scenario: Undo native prop placement

- **WHEN** an author undoes a new prop placement
- **THEN** the new placement disappears from the effective document and export
- **AND** the original track assets and other placements remain unchanged

### Requirement: Bind primitive streams to the material's render method

Newly written CRP primitives SHALL reference vertex-stream slots by the semantics of their material's render method, resolved from the track's own render-method records and the bindings its native primitives already use. Export SHALL NOT assume a fixed method's slot layout.

#### Scenario: Export an Opaque article

- **WHEN** an imported or generated article binds a material whose render method is `Opaque`
- **THEN** the staged primitive descriptors name the slots of the `Opaque` key table and the package round-trips byte-identically to the previous exporter

#### Scenario: Export a cutout article with a different method

- **WHEN** an `alphaMode=MASK` material resolves to a cutout template whose render method is `FullAmbient`
- **THEN** the staged primitives name that method's UV and VT slots and carry no descriptor for a kind the method does not bind
- **AND** the exported package keeps the cutout method and the texture alpha

### Requirement: Reject incompatible material and stream bindings

Export SHALL fail with a diagnostic naming the material, method and stream kind when a primitive needs a kind its material's render method cannot bind and the material's built options consume that kind. A kind the method cannot bind SHALL be omitted only when unused. Staged descriptors out of range for the material's key table SHALL fail the export. Alpha-mask materials SHALL keep their cutout render method.

#### Scenario: Reject an incompatible material and stream pair

- **WHEN** a primitive needs a stream kind its material's render method cannot bind and the material's built options consume that kind
- **THEN** the export fails with the diagnostic and no broken package is written

#### Scenario: Reject mismatched staged descriptors

- **WHEN** a staged primitive's descriptor is out of range for its material's key table or names a slot the method does not bind for that kind
- **THEN** the export fails instead of producing the package

### Requirement: Prepare large textured local models as one bounded operation

The editor SHALL accept a supported local GLB across multiple decoded image windows without resampling or changing source order for textured or masked geometry. It SHALL preserve shared image identity and reject per-file and cumulative imported image budget overruns before committing any edit.

#### Scenario: An image spans asset groups

- **WHEN** a textured local model requires more than one asset and more than one decoded image window
- **THEN** the complete placement uses one pivot, one FSH entry per embedded image and the source resolution and alpha policy
- **AND** one Undo and one Redo remove and restore the whole import without reading the GLB again

#### Scenario: Failure late in preparation

- **WHEN** the last image cannot decode, the active import budget is exceeded or the placement cannot be validated
- **THEN** no assets, placements or textures are added and the document revision and history are unchanged
