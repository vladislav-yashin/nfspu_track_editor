## ADDED Requirements

### Requirement: The editor has a consistent application icon

The editor SHALL use the approved dark circuit application icon for its desktop window and embed the matching multi-resolution icon in Windows executables.

#### Scenario: Open the desktop editor

- **WHEN** the editor starts with or without a track
- **THEN** its viewport options use the approved icon rather than the framework default

#### Scenario: Build the Windows executable

- **WHEN** the Windows release is built
- **THEN** the executable contains the matching icon group with resolutions from 16 to 256 pixels
- **AND** a failure to compile the Windows icon resource fails the build
