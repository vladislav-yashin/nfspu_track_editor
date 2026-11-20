# Spec Delta

## ADDED Requirements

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
