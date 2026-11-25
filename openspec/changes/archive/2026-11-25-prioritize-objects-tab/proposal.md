# Proposal

## Why

Object editing is the most frequent scene-list task, yet the scene panel opens on Cameras and lists Objects second, so users have to switch modes before every object edit.

## What Changes

- List the Objects mode before Cameras in the scene panel.
- Open the scene panel on Objects by default, including at launch before any track is open.
- Keep the existing mode-specific reset behavior when the user switches modes.
- Update the README scene-panel instructions to describe the Objects default.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing`: the scene list defaults to Objects mode and presents Objects before Cameras.

## Impact

The change is limited to the scene panel tab order and default mode in the desktop UI, the specification scenarios, and the README.
