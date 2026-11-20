# track-scene-editing Specification

## Purpose

Track authors can inspect the cameras of a locally installed track, edit their positions, and export a scene for replay verification in OpenUnleashed.

## Requirements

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

### Requirement: Export a staged camera scene

The editor SHALL export a complete camera scene at its game-relative path in a staging folder outside the source installation. The exported scene SHALL preserve every source byte outside the coordinate tokens of camera positions that differ from the imported state.

#### Scenario: Export a changed position

- **WHEN** the user exports after moving a camera
- **THEN** the staged scene reparses with the edited position and preserves all untouched camera data and triggers byte for byte
- **AND** the source installation files retain their original hashes

#### Scenario: Export an unchanged document

- **WHEN** the user exports a document whose positions match the imported scene
- **THEN** the staged scene matches the source byte for byte

#### Scenario: Reject an unsafe destination

- **WHEN** the resolved export destination falls inside the source installation
- **THEN** the editor reports the invalid destination before writing any file

#### Scenario: Export fails

- **WHEN** an export cannot finish writing the staged scene
- **THEN** the editor reports the failure and leaves any prior complete staged scene intact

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

### Requirement: Stage object scene and track geometry exports
The editor SHALL export the complete forward object scene and track CRP at their game-relative paths in a staging folder outside the source installation.

#### Scenario: Export transformed or deleted objects
- **WHEN** the user exports a modified object scene or track CRP
- **THEN** the exported file reparses with the edited transforms and without drawable geometry for deleted objects
- **AND** the SCN preserves all bytes outside the changed transform tokens and removed records, and the CRP preserves unrelated articles and their table indices
- **AND** the source installation is unchanged

#### Scenario: Export after undoing edits
- **WHEN** all objects in the selected resource match the imported state and the user exports it
- **THEN** the staged file matches the source byte for byte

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
- **THEN** the desktop track picker shows the available tracks
- **AND** inspect mode with the same argument lists their IDs without opening the editor

#### Scenario: Launch with a track ID

- **WHEN** the user supplies an installed track ID
- **THEN** open mode opens that track and inspect mode reports its geometry and camera counts
- **AND** an unknown ID produces a diagnostic

### Requirement: Navigate the active track from a scene list

The editor SHALL provide a scene list alongside the 3D viewport with explicit Cameras and Objects modes. The list SHALL use the available panel height and reflect the selection for the active mode. Object rows SHALL show the name as the primary label and identify the source and ID. The Objects mode SHALL retain filtering by name or ID.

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

The editor SHALL surface the active track and provide direct access to track opening, Undo, Redo, and staged export. The editor SHALL surface unresolved texture warnings with access to affected texture names and provide access to local MCP controls independently of the selected scene item.

#### Scenario: Choose a different track

- **WHEN** the user chooses a track candidate while another track is open
- **THEN** the displayed active track remains the currently loaded track until the requested track opens successfully

#### Scenario: Inspect workspace diagnostics

- **WHEN** the open track has unresolved texture references
- **THEN** the workspace displays a warning and the user can open the affected names without changing scene selection

#### Scenario: Open the MCP controls

- **WHEN** the user opens the MCP controls from the workspace
- **THEN** the editor shows the current server state and the existing enable, disable, and applicable copy actions independently of the inspector
