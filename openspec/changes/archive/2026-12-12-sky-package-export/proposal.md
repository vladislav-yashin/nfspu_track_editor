# Proposal

## Why

The engine loads a track's backdrop from three separate files, `GameData\Track\Sky\<stem>.fsh`
(textures), `<stem>.bin` (geometry) and `<stem>.txt` (layer configuration). The editor already
generates all three while staging a circuit, but the Enhanced package export drops them, so an
exported package cannot answer those loads and the engine falls back to its placeholder sky.

The loader trace of the reported run shows exactly that: `.\gamedata\track\Sky\brands_hatch_indy.fsh`,
`.bin` and `.txt` are requested as `open-existing` and none is served.

## What Changes

- Copy the staged `GameData/Track/Sky/<track-id>.fsh`, `.bin` and `.txt` files into
  `CustomTracks/<track-id>/` as `<track-id>_sky.fsh`, `<track-id>_sky.bin` and `<track-id>_sky.txt`.
- Declare them in the manifest as the optional resources `sky_textures`, `sky_geometry` and
  `sky_config` under schema 1, as one group: all three or none.
- Report a staged sky that has only some of the three files as `sky_incomplete` and write no ZIP, so
  a partial backdrop is never exported.
- Document the group in the export section of the README.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `enhanced-track-package-export` gains the optional, all-or-none sky group: the archive copies it,
  the manifest declares it, and the distributable validation withholds the ZIP while the group is
  partial.

## Impact

`src/enhanced_export.rs` and the distributable branch of `src/validation.rs`. The staged file set is
unchanged: `src/circuit.rs` already writes the three files through `circuit::sky_path`, which stays
the single definition of the staging layout.

The three manifest keys are not part of the loader's published schema 1 resource set, whose parser
rejects unknown fields. A package from this change therefore needs a loader build that accepts the
`sky_*` roles and answers `GameData\Track\Sky\<stem>.*` from the package. The values use the
`<track-id>_sky` stems instead of the game's plain `<track-id>.*` names because `textures` already
occupies `<track-id>.fsh` in the flat package directory, and the sky texture archive is a different
file.
