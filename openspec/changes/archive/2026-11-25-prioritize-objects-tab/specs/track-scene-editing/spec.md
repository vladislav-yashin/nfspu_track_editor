## MODIFIED Requirements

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
