## Why

Opening the editor executable on Windows creates a console alongside the editor window. Desktop users only need the editor window, while terminal users rely on the existing inspection output.

## What Changes

- Launch the editor without creating a console window on Windows.
- Preserve the existing terminal output and diagnostics for inspection commands.

## Capabilities

### Modified Capabilities

- `track-scene-editing`: Define Windows desktop launch behavior alongside the existing command-line modes.

## Impact

The Windows executable subsystem and startup code change. The executable name and command-line arguments stay the same.
