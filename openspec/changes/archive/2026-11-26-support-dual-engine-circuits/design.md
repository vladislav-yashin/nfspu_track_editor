# Design

## Context

Circuit generation produces staged route resources, and document staging adds the optional imported visual model. Both entry points already share the editor's staging pipeline. The first Small Race Track export ran in OpenUnleashed. The original v3.5 executable with NFS5 Enhanced needed local package repairs. Once the original engine could race on the track, the user confirmed that the final render revision displayed correctly.

## Goals / Non-Goals

**Goals:** Stage the same resource payload for both engines, prepare installation-specific registration, and preserve the editor's existing circuit and scene workflows.

**Scope:** Authored circuits on the original PC v3.5 executable with NFS5 Enhanced and the OpenUnleashed version supported by the editor. The original engine's resource conventions govern the shared export profile.

## Decisions

### Use one compatibility path for generation and staging

Build and validate shared resources after scene edits have been applied. Reuse the existing UI and MCP entry points and preserve revision checks. Derive registration files from each selected installation during staging. Keep the exported track ID and resource bytes identical across targets. Prepare registration in staging and publish only after resource and registration validation have succeeded.

### Encode collision as track surfaces

Use the original engine's conventions for world-road articles, drivable materials, indexed faces and simulation sections. The original loader turned a nonzero editor-only collision tag into the default object collision shape. In the observed hang the collision tree contained barriers and boxes, while the start grid repeatedly searched for a drivable surface. Keep editor identification in circuit metadata and validate that the generated faces cover the route and start samples. Test the measured widths, banking, and both racing directions together with the barrier and routing files.

### Apply the original renderer's resource conventions

Keep article and material ranges in the order expected by the original reader, rebuild relative offsets, and point the CRP texture reference at its own FSH. Publish the imported road through the static world path with its own display flags and the intended material bindings. Keep the drivable surfaces separate from display geometry.

The 1024×1024 imported textures triggered an allocation failure in the original engine. Use the stock track's conservative 256×256 ceiling for imported circuit textures in the initial profile, with valid mip chains and a checked aggregate budget. Cover both already-compatible textures and source images that need resampling.

The first visible mesh showed stretched triangles. Splitting it into 116 independently bounded articles made most of the mesh disappear. The accepted repair used shorter draws grouped into 15 articles and retained the previously working visibility bounds and LOD range. Treat those counts as fixture evidence. Derive conservative batch limits and validate their vertex streams, per-corner attributes, visibility bounds and LOD metadata. Require full-lap visual verification since a geometry round trip alone missed the visibility regression.

### Mirror installation-specific registration

Stage the catalogue, any required saved-record table updates, and the active locale resources by reading each installation's own source files. Preserve existing rows and translations, check for collisions before assigning IDs, and supply both title IDs where the engine uses an alias for the selector heading. Account for the OpenUnleashed profile record table and the NFS5 Enhanced `GameplayFixes` locale override when applicable. Document how to apply the staged files to isolated verification copies and record the tested configurations.

## Risks / Trade-offs

- Shared resource limits reduce texture detail and can increase the number of draws. Measure the fixture against both renderers before extending the profile to larger circuits.
- Visibility, start placement and AI behavior can differ between engines. Verify a generated simple circuit and a textured circuit with banking. Record package hashes and outcomes for each engine and configuration.
- Catalogue or locale layouts can differ across installations. Validate paths, record layouts and string IDs against each installation's own data before issuing registration files.
