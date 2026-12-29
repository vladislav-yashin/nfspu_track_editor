## Why

Imported native tracks can have a collision ribbon coarser than their visual asphalt. Editing a placed mesh cannot repair a native Road primitive, and patching CRP bytes by hand invalidates the package’s hash-bound rendering markers.

## What Changes

- Add a revision-checked MCP operation for inspecting and locally subdividing collision-only world Road primitives, with explicit world-space heights and seam validation.
- Apply one undoable in-memory edit; stage/export without touching the source, or separately invoke an explicit in-place save to the existing installed custom track. Rebind only previously valid renderer markers for known render-preserving transformations.

## Impact

Editor MCP, native track collision, enhanced package export. No changes to the game or Track Loader.
