## ADDED Requirements

### Requirement: Scene panel content stays within its allocated width

The Scene panel SHALL retain its configured width when a track is loaded and when the user changes Scene tabs. Its controls and list content SHALL fit within the panel without reserving hidden space from the viewport.

#### Scenario: Open a track in the normal desktop layout

- **GIVEN** the Scene panel has its normal fixed width
- **WHEN** a track with object names and editing controls is opened
- **THEN** the panel retains its normal width and Add object, Add knockable and Import GLB remain visible on a single row
- **AND** the viewport begins immediately beside the panel

#### Scenario: Change Scene tabs in compact layout

- **GIVEN** the editor uses the compact layout
- **WHEN** the user switches between Objects, Cameras and Edges
- **THEN** the panel retains its configured compact width, wrapping the controls when necessary, and contents do not overflow into the viewport
