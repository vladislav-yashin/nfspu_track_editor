## ADDED Requirements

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

### Requirement: Preserve tracks without flythrough edits

The editor SHALL preserve unedited flythrough resources and SHALL NOT create a flythrough automatically when opening or exporting a track.

#### Scenario: Export a track without flythrough changes

- **WHEN** a track is exported without edits to its flythrough
- **THEN** existing flythrough data is preserved unchanged
- **AND** an absent flythrough stays absent
