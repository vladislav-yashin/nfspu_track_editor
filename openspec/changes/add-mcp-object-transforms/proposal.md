# Proposal

## Why

Placing repeated props currently requires reconstructing each transform. There is no tool for changing size or matching a contact height.

## What Changes

- Expose `scale_object`, `duplicate_object` and `snap_object_to_ground` for supported forward SCN placements.
- Restrict ground snapping to configurations whose rigid group translation and stable repeated contact are representable with finite `f32` placements; reject numerically unstable requests without changes.
- Keep split imports aligned and report effective XYZ scale and affected IDs.
- Validate pending changes by staging outside the source installation.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` gains placement transforms, clone identity and ground contact.

## Impact

Object records, document history, collision queries, viewport and SCN staging. Requires `add-mcp-edit-history`.
