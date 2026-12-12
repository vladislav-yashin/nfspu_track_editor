# Integrate Track Loader

## Why

Desktop authors currently have to stage a new circuit, export a ZIP, and extract it before Track Loader can see it. The editor also omits those installed packages from the track list.

## What Changes

- Discover schema 1 packages in the selected installation's `CustomTracks` directory and open them alongside stock tracks.
- Install a validated package directly when creating a circuit from JSON in the desktop editor. Install the supplied Track Loader ASI if it is absent. Require NFS5 Enhanced before creating the circuit.
- Label the ZIP export action **Export track loader package…**.

## Capabilities

### Modified Capabilities

- `track-scene-editing`: Discover and open installed loader packages.
- `playable-circuit-creation`: Publish desktop circuit creation directly into the selected game folder and update the export label.

## Impact

Track discovery, desktop creation, package serialization, and release packaging change. The staged MCP creation and export tool contracts remain available.
