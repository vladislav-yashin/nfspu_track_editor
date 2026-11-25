# Design

## Context

See `proposal.md` for motivation and the delta specs for required behavior. The document already stores each SCN placement as an `Object` with a stable vector index, an absolute transform offset from the imported basis, and a source `MeshKey`. The forward scene writer edits existing GEOM records by source token, and deletes whole records by recording byte ranges. The viewport uploads every drawable library article, so any placeable asset already has a GPU mesh and texture set that a dialog can render.

## Goals / Non-Goals

**Goals:**

- Reuse the existing object model, history, save pipeline, and viewport rendering for created placements.
- Keep the game resource format unchanged except for appended GEOM records.
- Give the editor and MCP the same asset list and creation validation.

**Non-Goals:**

- Creating or cloning CRP articles, editing their tables, or changing article indices.
- Importing external meshes or textures.
- Scale editing, prefab hierarchies, or placement of assets from other tracks.
- Creating placements in camera scenes or extra skill-test scenes.

## Decisions

- **Collect library assets in the document.** Add a `LibraryAsset { tag, name, fourcc }` value and build the list from `TrackGeometry.library`, keeping only articles with at least one drawable mesh and a non-zero tag. Store the list on `Document` so the inspector, dialog, and MCP read one authoritative source. Duplicate tags keep the first name; entries sort by display name and tag for stable output.
- **Upload all library meshes.** Pass all library articles through the existing `drawable_articles` path instead of filtering by `TrackGeometry.instances`. This makes newly created assets render immediately and lets the texture catalog describe them. The trade-off is a one-time cost for unused assets at track load; lazy GPU upload would require mutable mesh buffers and is not worth the complexity here.
- **Represent creation as an object origin.** Add `created: bool` to `Object`. A created object starts with identity imported basis, native scale, `original == transform`, and no source `ScnRecord`. Creation appends the object and commits the existing `Edit::Object { before: None, after: Some(transform) }` edit, so Undo hides it and Redo restores the same ID without a new edit type. `changed()` returns true for a created object only while it is visible, avoiding a false unsaved state after Undo.
- **Generate the GEOM record at save time.** Extend `write_scn` to append records for visible created objects after the original scene tail. Use the existing SCN line ending, the GEOM version already present in the file (v5 by default), ten parameter tokens for v5 or eight for v4, and scale `100`. Append without rewriting existing records, then reparse and compare every expected element, including the additions.
- **Default the dialog from the current context.** When an object is selected, seed position and rotation from it; otherwise expose a viewport target point near the current view and seed position from there with zero rotation. Keep both fields editable before creation so the user can place the object precisely.
- **Preview the selected asset in the dialog.** Reuse the uploaded library mesh and the existing viewport renderer in a small paint callback beside the asset list. Frame the mesh from its triangle bounds and rotate the model continuously around the world Y axis while the dialog is open, so the user can inspect it from all sides. The preview is independent of the placement rotation fields. Keep the dialog around 520 points wide, give the list a 330-point column and the preview a compact 160 by 180 area, and reserve roughly 45% of the available window height for the list within 220 to 400 points. Force the list column to keep that height even when it has few entries, so the scroll surface stays tall and shows at least eight rows in the default window while leaving the transform fields usable. If no asset is selected or no mesh can be framed, show a placeholder and leave the rest of the dialog usable.
- **Share validation between editor and MCP.** Add one document method that validates finite values, normalizes rotation offsets, verifies the asset tag belongs to the current library, and requires both the loaded forward scene and its save path. The UI and MCP call it directly; MCP maps failures to `conflict` or `invalid_object_creation`.

## Risks / Trade-offs

- [Loading every library mesh increases track open time and GPU memory] → Only upload articles with non-empty drawable meshes, and accept the cost as the simplest way to support arbitrary placement without rebuilding GPU buffers after every creation.
- [Appending records can change the forward scene layout] → Preserve all source bytes, append a single well-formed record per object, reuse the file's version and line endings, and verify the complete parse before publishing.
- [Created object IDs survive Undo as hidden slots] → Treat deleted state as the visibility gate everywhere, including save snapshots and list output, so hidden slots never leak into the scene.
- [Asset tags can be ambiguous or empty] → Deduplicate by tag, skip zero tags and articles without geometry, and reject tags that are not in the current asset list.
- [A track can have a forward scene path but no loaded scene bytes] → Require both the loaded scene and its save path before enabling creation and report the unavailable state in the UI and MCP.
