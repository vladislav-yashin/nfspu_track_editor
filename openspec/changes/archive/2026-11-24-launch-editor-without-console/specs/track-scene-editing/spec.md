## ADDED Requirements

### Requirement: Launch the Windows editor without creating a console

The Windows executable SHALL open the graphical editor without creating a console window and SHALL support standard output and error when inspection runs from the terminal.

#### Scenario: Open the executable in Windows

- **WHEN** the user opens the editor executable without arguments from Windows Explorer
- **THEN** the editor window opens without a separate console window

#### Scenario: Inspect a track from a terminal

- **WHEN** the user runs the documented inspection command from a Windows terminal
- **THEN** inspection results go to standard output and diagnostics go to standard error
