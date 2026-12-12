# Export Installed Track Loader Packages

## Why

The editor can open installed schema 1 packages from `CustomTracks`, but export is limited to tracks with editor route metadata. Authors need to redistribute installed packages and their edits using the same export command.

## What Changes

- Enable **Export track loader package…** for open Track Loader packages regardless of editor route metadata.
- Export the resources and filenames declared by the installed manifest, with current document edits applied.
- Prefill package metadata from the existing manifest and keep optional compatibility fields absent unless selected.

## Capabilities

### Modified Capabilities

- `enhanced-track-package-export`: Export installed packages using their existing schema 1 resource declarations.

## Impact

Desktop and MCP share the package export implementation. Generated native circuits continue to use their existing staging and validation workflow.
