# Design

## Context

`Alps::load` uses the pinned OpenUnleashed `TrackAssets` loader, which already decodes the required track texture packs. The editor currently retains the geometry and discards the texture data. `Preview` flattens world articles and placed instances into one indexed draw with a palette color derived from each mesh part's material index.

## Goals / Non-Goals

The preview will resolve and upload the base surface textures used by the current geometry and support texture cutouts. Full game rendering parity, including sky, environment mapping, UV animation, and multipass effects, is outside this change's scope.

## Decisions

- Resolve textures through `TrackAssets::materials()` and `Material::texture_name()` using the CRP material index on each mesh part and the decoded FSH entry names, as the pinned upstream renderer does for base textures. Carry only the preview inputs through import. Use the mesh UVs and confirm their orientation with installed assets. Retain the existing import error path for failed loads of required packs.
- Keep the existing OpenGL callback, geometry transforms, and indexed buffers. Include UVs in the vertex format and batch index ranges for materials with compatible texture and render state. Reuse GPU textures across batches and upload the available mip chain. Draw cutouts with alpha testing so transparent texels leave the depth buffer available to surfaces behind them.
- Use the current shaded palette for materials without a usable base texture. Aggregate unresolved references into one viewport diagnostic and omit diagnostics for intentionally untextured materials. Release transient decoded pixels after upload. Make the preview responsible for releasing its textures and buffers on replacement, failed construction, and shutdown.

## Risks / Trade-offs

- An incorrect texture key or UV orientation can look plausible at a distance. Verify a recognizable road marking and scenery surface at close range using the original assets.
- Flattening a large track into many draws can hurt navigation responsiveness. Check orbit and zoom on the full Alps preview after batching, including around dense scenery.
