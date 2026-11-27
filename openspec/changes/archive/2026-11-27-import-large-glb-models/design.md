# Design

## Context

See `proposal.md` for motivation. The current importer decodes one GLB into a `Prepared` model, enforces 8 MiB and aggregate geometry limits, assigns one asset tag, and commits one `Edit::Import`. `Document::import_object` allocates one FSH entry per image and one placement. The MCP surface accepts only Base64, so the request body is bounded by the encoded GLB size.

The GLB is visual data only. The generated circuit remains the source of drivable collision, barriers, start data, and racing lines.

## Goals / Non-Goals

**Goals:**

- Accept a local GLB path with a bounded read and a clear memory limit.
- Report enough metadata before import to let an agent decide whether and how to split.
- Split a large model into aligned import groups with shared textures and one undo step.
- Preserve UV0, base-color bindings, sampler addressing, and alpha-mask pixels.
- Keep the existing Base64 tools and request shapes working.

**Non-Goals:**

- Deriving a playable route, collision mesh, barriers, or racing line from a GLB.
- Alpha-blend materials or order-independent transparency.
- Multiple UV sets, normal maps, emissive maps, or KHR_texture_transform.
- External `.gltf` + `.bin` imports; the input remains a self-contained GLB.
- A general asset-management UI beyond the existing import and placement flow.

## Decisions

### Keep path import additive

Add path-based MCP operations rather than changing the existing Base64 requests. A path request carries the same document, revision, placement, rotation, and binding fields, plus an optional split configuration. Rationale: existing clients keep working and path requests bypass the MCP body limit without weakening the Base64 validation path.

Alternative considered: add a `glb_path` field to the existing request. That complicates schema, error codes, and body-limit handling; separate tools are clearer.

### Split at the part level, not at the file level

`object_import` already produces `Model.parts` with material, vertices, UVs, and indices. Partition those parts into groups that satisfy the per-asset budgets. Prefer node boundaries, then spatial buckets, then material buckets, so each group is spatially coherent and has few materials. Rationale: a node-level split preserves authored grouping; a spatial fallback handles a single oversized node. The planner searches for the fewest groups of whole nodes and spatial chunks within an explicit work budget. Inspection reports a limit error when it cannot establish the minimum within that budget. The optional `split.max_groups` caps the accepted group count.

Alternative considered: re-encode the GLB into several GLBs on disk. That adds a second serialization format and makes texture deduplication harder.

### Share textures across the import operation

Create one image-to-FSH-name map for the whole import. Every group's material references the same map. `Prepared::assign` needs an assignment context that accepts an existing name map instead of allocating per group. Rationale: 17 groups must not produce 17 copies of the same texture or exhaust four-character FSH names.

### Group placements for transforms

Split groups become multiple library assets and placements, but they carry a shared model-group identifier. The first implementation can keep the group in the in-memory `Document` and expose one `move_object_group`/`rotate_object_group` operation or make a group selection move all members. Rationale: each group needs its own CRP article for draw and culling, but the author must not accidentally misalign the model.

Alternative considered: one compound asset with multiple CRP articles. That is cleaner for the object list but requires a larger change to `Asset`, `LibraryAsset`, placement serialization, and `append_assets`. It can be a follow-up if the group UX proves insufficient.

### Preserve alpha only for cutout materials

Decode PNG/JPEG alpha without forcing it to 255. For `MASK`, select a cutout material template from the active track and set the texture and addressing. Preserve the decoded alpha channel and use the track material’s alpha threshold in the staged resources. For `BLEND`, return a diagnostic and reject the import. Rationale: cutout is common for foliage and fences and uses existing material states; blend needs sorting and a different draw path.

### Bound path reads separately from Base64

Read a local path with a hard byte limit and reject a file that exceeds it before decoding. Use a 128 MiB local file limit and retain the existing 8 MiB Base64 limit. Rationale: a path can address a much larger file, but the process still needs a predictable memory ceiling.

## Risks / Trade-offs

- **Memory pressure from a large GLB** → reject above a documented limit; decode one buffer; drop source bytes after `Prepared` construction where possible.
- **Many draw articles and object rows** → group placements and report the group count in the preview; keep spatial grouping to reduce draw calls.
- **Duplicate textures or FSH exhaustion** → one image map per import, validated against existing names before assignment.
- **Cutout material absent from the template track** → report the missing material profile and reject the masked import rather than silently converting to opaque.
- **A single oversized primitive with no node boundary** → fall back to triangle-level spatial partitioning; this may split a material's mesh but preserves UVs and winding.
- **Path read is a local file capability** → keep the endpoint loopback-only and document that path import reads files as the current user; optionally restrict to configured import roots in a later change.

## Migration Plan

No on-disk format migration. Existing Base64 imports and saved assets remain valid. New split imports produce ordinary CRP articles, FSH entries, and scene placements, so older builds can still load the resulting track; only the editor needs the new grouped-import metadata while the import is in memory. If the group metadata is not serialized, reopening the track shows independent placements, which is a known limitation until a compound-asset format is introduced.
