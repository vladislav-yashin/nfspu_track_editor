# Proposal

## Why

`Save changes` preserves texture dimensions, while staging a generated circuit silently reduces every texture whose largest side exceeds 256 pixels. The same document therefore produces different FSH pixels depending on which action the user chooses, and a 1024×1024 imported texture is degraded only in the staged package. The two paths should serialize the same texture state.

## What Changes

- Stop resampling circuit textures during staging. `Save changes`, `Export textures`, and `Stage track` SHALL write the same FSH entries with the same dimensions and pixels for the same document state.
- Keep the existing decoded-texture budget, FSH block-size limit, and maximum FSH dimension checks. These become shared preflight checks for both save and stage instead of an implicit resize step.
- Rebuild mip levels from the output dimensions when a texture replacement changes the image size, instead of inheriting the original entry's level count.
- Report a warning when an entry exceeds the original engine's known 256-pixel comfort limit. The warning SHALL NOT block publication; the existing 64 MiB decoded budget and 16 MiB FSH block limit remain errors.
- Document that 1024×1024 textures are preserved, and that the original PC v3.5 renderer may reject large textures; OpenUnleashed remains the primary verification target for full-resolution packages.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `playable-circuit-creation`: generated-circuit staging preserves source texture dimensions and uses the same FSH serialization as in-place saving; large textures produce a non-blocking compatibility warning.
- `track-package-validation`: FSH validation reports textures above the original engine's 256-pixel comfort limit as a warning while keeping dimension, budget, and block-size limits as errors.
- `track-scene-editing`: saving and staging share one FSH path, and replacement mip chains are regenerated from replacement dimensions.

## Impact

Circuit staging, `Document::texture_bytes`, `fsh_export::circuit_archive`, texture replacement, FSH validation, MCP staging and validation responses, the editor documentation, and the existing circuit texture tests. Full-resolution packages may be larger and may not run in the original v3.5 renderer; this is surfaced as a validation warning.
