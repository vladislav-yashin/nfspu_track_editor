# Proposal

## Why

Saving a track currently requires selecting a staging folder and exporting each resource separately. Track authors want one action that saves all committed changes where the game loads the active track.

## What Changes

- **BREAKING** Replace the Stage export menu with a Save changes button that writes to the installation from which the active track was opened.
- Save the changed camera scene, optional forward object scene, and track geometry under their existing filenames. Determine changes relative to the last successful save of each resource.
- Keep Undo and Redo available after saving. Report failed writes accurately and retain unsaved edits for retry.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing` updates the desktop save workflow, file preservation guarantees, and track replacement prompt.

## Impact

The desktop toolbar, document persistence, and replay verification instructions will change. Saving replaces files in the selected installation. Development and verification use isolated game data.
