# Proposal

## Why

Newly written CRP primitives bind their vertex streams with the fixed slot numbers of the `Opaque` render method's key table. On Nordschleife all 1090 imported asphalt primitives carried `alphaMode=MASK` materials that resolved to a `FullAmbient` cutout template, and the exporter still wrote the `Opaque` slots DF=9, UV=10, VT=11. `FullAmbient` has ten keys with UV=8, VT=9 and no DF key, so the engine indexed past the material's lookup table and Porsche crashed at `Porsche.exe+4A59F`. An A/B package that only renamed the eleven materials to `Opaque` loaded and raced, confirming the slot layout, not alpha masking, broke the scene.

## What Changes

- Bind every newly written primitive stream to the semantics of its material's render method instead of fixed `Opaque` slots.
- Verify the binding when articles are exported and reject incompatible material/stream pairs with a specific diagnostic instead of writing a broken package.
- Keep alpha-mask support: the cutout template selection stays and `MASK` materials are not converted to `Opaque`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `track-scene-editing` — Imported visuals, private mesh articles and generated road articles SHALL reference stream slots by their material's render method, and export SHALL verify the correspondence.

## Impact

`src/crp_export.rs` (`primitive_parts`, `primitive_bytes`, `append_assets`, `private_article_parts`, the staged round-trip check) and the callers in `src/circuit.rs` and `src/mesh_edit.rs`. Regressions cover `Opaque`, `FullAmbient` and rejected pairs; in-game verification uses the Nordschleife asphalt GLB from the user's 2026-12-13 MCP staging folder.
