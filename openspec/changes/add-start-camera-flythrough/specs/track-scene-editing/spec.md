## ADDED Requirements

### Requirement: Author the pre-race flythrough independently

The editor SHALL let authors create and edit the camera movement played before a race without changing existing replay cameras or grid placement. Committed flythrough changes SHALL participate in editor history.

#### Scenario: Author and undo a flythrough

- **WHEN** an author creates or changes a supported flythrough
- **THEN** the editor validates and stores the change
- **AND** undo restores the previously authored state without changing replay cameras or starting positions

### Requirement: Preserve tracks without flythrough edits

The editor SHALL preserve unedited flythrough resources and SHALL NOT create a flythrough automatically when opening or exporting a track.

#### Scenario: Export a track without flythrough changes

- **WHEN** a track is exported without edits to its flythrough
- **THEN** existing flythrough data is preserved unchanged
- **AND** an absent flythrough stays absent
