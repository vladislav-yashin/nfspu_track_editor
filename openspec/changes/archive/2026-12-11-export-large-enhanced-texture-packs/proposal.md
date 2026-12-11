## Why

The DX11 track loader can use a single high-resolution FSH, and a 353 MiB Brands Hatch pack has already completed a live race. The editor currently applies a 64 MiB circuit texture budget during save and staging, and the Enhanced ZIP writer reads the whole staged texture archive into memory.

## What Changes

- Allow Enhanced package export to stage and preserve larger supported track texture archives.
- Write the staged texture archive to the Enhanced ZIP with bounded additional memory.
- Keep the single schema 1 texture resource and use the acceleration preference defined by `export-enhanced-track-acceleration`.
- Document the compatible loader requirement and the author's responsibility for native texture compatibility when disabling acceleration.

## Capabilities

### New Capabilities

### Modified Capabilities

- `enhanced-track-package-export`: Export a single high-resolution track texture archive through the desktop and MCP.

## Impact

The circuit texture checks, Enhanced staging, ZIP writer, and packaged installation instructions are affected. Existing native export paths retain their compatibility checks. The change ships no second texture archive and introduces no manifest field.
