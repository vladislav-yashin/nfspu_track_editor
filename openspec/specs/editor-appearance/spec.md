# editor-appearance Specification

## Purpose

The editor chrome and viewport overlays follow the operating system's light or dark appearance, and every theme renders with an intentional, legible palette instead of a mixture of custom and default colours.

## Requirements

### Requirement: Editor follows the operating system appearance

The editor SHALL render with its dark palette when the operating system reports a dark appearance and with its light palette when the operating system reports a light appearance. The active palette SHALL apply to the widget chrome, the panel frames and the custom-painted viewport overlays alike.

#### Scenario: Launch while Windows uses the light theme

- **WHEN** the editor starts and the operating system reports a light appearance
- **THEN** panels, menus, tooltips, text fields, combo boxes, scrollbars and viewport overlays all use the light palette

#### Scenario: Launch while Windows uses the dark theme

- **WHEN** the editor starts and the operating system reports a dark appearance
- **THEN** the editor renders exactly as it does today, with no light-palette colours visible

#### Scenario: Operating system theme changes while the editor runs

- **WHEN** the user switches the Windows app theme while the editor is open
- **THEN** the next frame renders every surface and overlay with the palette of the new theme, without restarting the editor or losing the open document

### Requirement: Neither theme mixes palettes

Every colour the editor paints SHALL come from the palette of the active theme. No surface or overlay SHALL keep a colour from the other theme, and no surface SHALL fall back to a framework default colour that was not part of that theme's palette.

#### Scenario: Light theme leaves no dark chrome

- **WHEN** the light palette is active
- **THEN** panel frames, the compact inspector, the viewport background, the empty-viewport hint, the viewport help box, camera markers and labels, the texture-preview checkerboard, scene rows and the destructive confirmation button all use light-palette colours

#### Scenario: Dark theme leaves no light chrome

- **WHEN** the dark palette is active
- **THEN** the same surfaces use only dark-palette colours, including menus, tooltips and text edit backgrounds

### Requirement: Each theme defines the complete palette

Each theme SHALL define a value for every palette role: panel background, raised surface, recessed background, border, muted annotation text, accent, warning and danger.

#### Scenario: Palette roles resolve in both themes

- **WHEN** the editor resolves the palette for the dark theme and for the light theme
- **THEN** both palettes provide a value for every role and the two palettes differ in their background, surface, recessed and border values

### Requirement: Text stays legible in both themes

Text drawn with palette colours SHALL keep a contrast ratio of at least 4.5:1 against the background it is drawn on, in both themes.

#### Scenario: Annotation text on the panel background

- **WHEN** the editor draws muted annotation text on the panel background of either theme
- **THEN** the contrast ratio between the text colour and the background is at least 4.5:1

#### Scenario: Warning and error text on the panel background

- **WHEN** the editor draws warning or danger text on the panel background of either theme
- **THEN** the contrast ratio between the text colour and the background is at least 4.5:1

#### Scenario: Label of the destructive confirmation

- **WHEN** the editor shows the delete confirmation in either theme
- **THEN** the button label contrasts against the button fill by at least 4.5:1

#### Scenario: Object name drawn over the viewport

- **WHEN** the editor draws the hovered object name over the viewport background in either theme
- **THEN** the contrast ratio between the text colour and the viewport background is at least 4.5:1

### Requirement: Accent and selection cues stay distinguishable

The accent colour SHALL contrast against the panel, raised surface and viewport background of both themes by at least 3:1, so that selection outlines, camera markers and gizmo handles stay visible.

#### Scenario: Selection outline in the light theme

- **WHEN** the light palette is active and the editor draws a selection outline or a gizmo handle on the viewport background
- **THEN** the accent colour contrasts against that background by at least 3:1

### Requirement: The editor has a consistent application icon

The editor SHALL use the approved dark circuit application icon for its desktop window and embed the matching multi-resolution icon in Windows executables.

#### Scenario: Open the desktop editor

- **WHEN** the editor starts with or without a track
- **THEN** its viewport options use the approved icon rather than the framework default

#### Scenario: Build the Windows executable

- **WHEN** the Windows release is built
- **THEN** the executable contains the matching icon group with resolutions from 16 to 256 pixels
- **AND** a failure to compile the Windows icon resource fails the build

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
