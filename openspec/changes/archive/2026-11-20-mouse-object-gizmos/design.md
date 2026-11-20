# Design

## Context

The viewport renders decoded Alps meshes with OpenGL and projects object pivots to egui. Selection and transforms currently live in the Objects inspector and in document edits shared with MCP. Object transforms are stored as a world position and fixed-axis rotation offsets from the imported orientation, and the document commits one revision per edit. The camera view is an orbit camera with right-drag orbit, middle-drag pan, and wheel zoom.

See `proposal.md` for motivation and `specs/track-scene-editing/spec.md` for the behavior contract.

## Goals / Non-Goals

**Goals:**

- Pick objects from the rendered geometry and edit them with explicit viewport handles.
- Keep drag previews outside document history and commit at most one edit per drag.
- Make accidental edits hard through handle-only activation, a movement threshold, and confirmed deletion.
- Reuse the existing object transform and history model without changing exports or MCP schemas.

**Non-Goals:**

- Snapping, grid constraints, scaling, multi-object selection, or undoable selection changes.
- Editing through object bodies or keyboard transform shortcuts.
- Changes to camera selection or camera editing behavior.
- New export formats or changes to GEOM/CRP serialization.

## Decisions

- **CPU triangle picking per mesh key.** Retain the generated vertex positions and triangle indices in `Preview` while uploading them to OpenGL. A click builds a world ray from the inverse view-projection matrix and intersects it with every visible object's mesh in local space using the inverse object model. The closest hit wins. This is more faithful than pivot proximity and reuses one mesh for all placements that share a GEOM tag. A pivot-radius fallback remains for objects whose mesh is tiny or not currently drawn.
- **World-axis handle geometry in screen-constant size.** The selected pivot projects to the screen, and the view provides world units per pixel at that depth. Axis arrows and rotation rings are sized from that scale so they stay usable at any zoom. Move drags project pointer displacement onto the projected axis and convert pixels back to world units along that axis. Rotation drags use the change in pointer angle around the projected pivot and apply it to the selected world axis.
- **Explicit Move/Rotate mode and handle hit-testing.** Only the active mode's handles accept edits. The object body and pivot circle are selection-only. Handles are hit-tested before object picking, with a small pixel tolerance.
- **Pending transform state outside the document.** A drag stores the object ID, handle axis, start pointer, start transform, and pending transform in the editor. Painting substitutes the pending model for that object while the document stays untouched. Releasing after the threshold calls the existing `Document::edit_object` once; Escape, selection changes, tab changes, revision changes, or lost pointer contact discard the pending state. This avoids undo-history spam and makes cancellation exact.
- **Confirmation dialog for delete.** The viewport delete handle only opens a modal confirmation naming the object. Confirming calls `Document::edit_object(id, ObjectEdit::Delete)`; cancelling changes nothing. The inspector Delete button uses the same dialog instead of deleting immediately.
- **No mutation from navigation or selection.** Orbit, pan, and zoom stay on secondary and middle buttons. Left-click selection and left-drag on a body never create a transform edit. The drag threshold prevents incidental clicks on handles from changing the object.

## Risks / Trade-offs

- CPU picking stores a second copy of triangle positions, increasing memory use for large meshes → store only positions per triangle and reuse the existing upload pass instead of duplicating textures or indices.
- Axis projections become unstable when an axis points almost directly at the camera → clamp the projected axis length and fall back to a minimum world-per-pixel factor so a drag cannot jump.
- Screen-angle rotation does not follow a 3D ring exactly under perspective → it is predictable across camera angles and matches the fixed world-axis rotation model; the preview shows the committed result.
- A drag could be interrupted by a document change from MCP → revision checks cancel the pending transform rather than overwriting the newer state.
- Objects that share a mesh key can overlap on screen → nearest triangle hit along the ray selects the front object deterministically.

## Migration Plan

No data migration. Existing documents, MCP calls, and exports are unaffected.
