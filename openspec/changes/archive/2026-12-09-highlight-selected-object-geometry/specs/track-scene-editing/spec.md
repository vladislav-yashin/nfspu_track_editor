# Spec Delta

## ADDED Requirements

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
