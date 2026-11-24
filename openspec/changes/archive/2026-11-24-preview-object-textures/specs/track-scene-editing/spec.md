## ADDED Requirements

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
