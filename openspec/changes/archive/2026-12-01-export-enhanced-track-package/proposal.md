# Proposal

## Why

Circuit authors need a redistributable export that players can install beside an existing NFS5 Enhanced game without editing stock files.

## What Changes

- Add an Enhanced package export profile that writes `CustomTracks/<track-id>/manifest.json` (package contract schema 1), the circuit resources and a README with requirements and installation steps.
- Validate the prepared circuit with the existing preflight, then validate the manifest metadata, field limits and package-relative resource references before writing the ZIP.
- Expose display name, version and author through the desktop UI and MCP while keeping the circuit identity stable across exports.
- Do not bundle the loader ASI with the archive. The README names `nfs5_custom_tracks.asi` as an external requirement.

## Capabilities

### New Capabilities

- `enhanced-track-package-export`

### Modified Capabilities

None.

## Impact

Consumes the versioned package contract documented by `nfs5_track_loader`. Reuses the editor's existing staging, validation and document revision checks. In-game acceptance of the loader and record persistence stays with the loader changes (`load-custom-track-packages`, `persist-custom-track-records`) and is not part of this change.
