# Proposal

## Why

Selecting a game installation currently only populates the Track menu, so the viewport stays empty until the user reopens the menu and picks a track. Opening the first available track immediately gives the editor something useful to show and matches the one-click behavior already used inside the Track menu.

## What Changes

- After a successful installation discovery, open the first editable track in sorted order automatically.
- Keep the replacement confirmation when the active document has unsaved edits; cancel preserves the active document.
- Launching open mode with an installation but no track ID opens the first track; an explicit track ID still wins.
- If the first track fails to load, report the error and keep the current document and installation state; do not try other tracks silently.
- Update the README to describe the new default.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing`: opening an installation immediately opens the first available track, and open mode with an installation alone opens that track.

## Impact

The change affects the desktop installation picker, track loading at startup, the specification scenarios for track discovery and launch, and the README.
