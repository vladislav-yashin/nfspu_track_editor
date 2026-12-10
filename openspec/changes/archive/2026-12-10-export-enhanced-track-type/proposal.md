# Proposal

## Why

The Enhanced ZIP export currently omits the track type, so the loader registers even a closed layout as a sprint. Authors need to carry the intended race type with the package.

## What Changes

- Offer Circuit and Sprint in the Enhanced package export dialog and expose the same selection through MCP.
- Write the selected value to the optional schema 1 manifest field `track_type`.
- Document compatibility with the companion `nfs5_track_loader` change `load-custom-track-type`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `enhanced-track-package-export` carries the author's selected track type into the exported manifest.

## Impact

Enhanced export UI and MCP inputs, manifest serialization, export tests, and package installation instructions. Packages with `track_type` need a loader that supports the field.
