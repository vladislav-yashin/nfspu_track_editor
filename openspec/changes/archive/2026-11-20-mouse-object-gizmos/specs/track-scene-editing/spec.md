# Spec Delta

## ADDED Requirements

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

- **WHEN** the user orbits, pans, or zooms while the pointer is over a selected object
- **THEN** the view changes and the object's transform and the document revision stay unchanged

#### Scenario: Drag below the threshold

- **WHEN** the user presses a gizmo handle and releases it without moving beyond the activation threshold
- **THEN** no edit is recorded and the object keeps its committed transform

#### Scenario: Drag the object body

- **WHEN** the user left-drags an object's rendered mesh instead of a gizmo handle
- **THEN** the object may become selected but its transform does not change
