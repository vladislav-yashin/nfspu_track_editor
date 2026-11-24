# Proposal

## Why

The object inspector lists texture names and dimensions. Users need to see the image to identify the right texture before replacing it and to confirm the result afterward.

## What Changes

- Show a thumbnail next to each texture in the selected object's existing texture list.
- Open a larger, aspect-ratio-preserving preview when the user activates a thumbnail. Use a checkerboard to make transparency visible.
- Show the current image and replacement status after texture edits, Undo, and Redo in both inspector layouts.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing` gains visual inspection of the selected object's listed track textures.

## Impact

The object inspector and the document's internal texture access use the existing FSH catalog and replacement history.
