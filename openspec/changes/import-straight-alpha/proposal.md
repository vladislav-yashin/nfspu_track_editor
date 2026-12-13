## Why

GLBs with ordinary transparent windows, foliage or decals currently fail inspection even if a straight-alpha profile is present in the track. Treating them as cutouts loses intermediate alpha.

## What Changes

- Accept BLEND as a distinct material mode in import, inspection and interactive previews.
- Preserve ordered faces and texture alpha. Bake material multipliers where no diffuse stream exists.
- Select an evidenced, culled, straight-alpha CRP profile; report renderer limitations. Fail before publication if unavailable.

## Impact

The file picker, local MCP import and the existing staging path share this conversion. No collision, game, loader, converter, archive layout or installation changes.
