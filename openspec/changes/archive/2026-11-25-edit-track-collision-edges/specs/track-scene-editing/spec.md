# Spec Delta

## ADDED Requirements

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
