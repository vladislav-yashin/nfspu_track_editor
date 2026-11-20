# Spec Delta

## ADDED Requirements

### Requirement: Edit existing scene objects
The editor SHALL list the GEOM placements and drawable CRP articles in the loaded Alps scene and allow users to select, focus, move, rotate, and delete them. Object edits SHALL share the camera edit history and update the viewport and inspector.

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
