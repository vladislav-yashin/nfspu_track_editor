# Proposal

## Why

Placing repeated props currently requires reconstructing each transform. There is no tool for changing size or matching a contact height.

## What Changes

- Expose `scale_object`, `duplicate_object` and `snap_object_to_ground` for supported forward SCN placements.
- Restrict ground snapping to absolute Y coordinates of at most 256 metres for member pivots, contacts, drawable lower bounds and proposed placements; reject out-of-range or otherwise numerically unstable `f32` configurations without changes.
- Keep split imports aligned and report effective XYZ scale and affected IDs.
- Validate pending changes by staging outside the source installation.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `editor-mcp` gains placement transforms, clone identity and ground contact.

## Impact

Object records, document history, collision queries, viewport and SCN staging. Requires `add-mcp-edit-history`.
