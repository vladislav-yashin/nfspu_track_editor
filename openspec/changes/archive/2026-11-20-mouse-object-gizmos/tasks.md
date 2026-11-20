# Tasks

## 1. Viewport picking and gizmo geometry

- [x] 1.1 Retain per-mesh triangle positions and add ray construction plus nearest-hit object picking in `src/viewport.rs`; verify unit tests cover a hit, a miss, and the nearest of two objects.
- [x] 1.2 Add screen-constant gizmo axis and ring geometry, handle hit-testing, and object model preview support; verify unit tests cover axis projection and rotation angle changes.

## 2. Editor interaction

- [x] 2.1 Select objects by clicking their mesh in the Objects tab and keep viewport, list, and inspector selection in sync; verify clicking a mesh, overlapping meshes, and empty space in the running editor.
- [x] 2.2 Implement Move/Rotate modes, drag threshold, pending preview, Escape and interruption cancellation, and one history entry per completed drag; verify move, rotate, undo, redo, and unchanged short drags.
- [x] 2.3 Add the viewport delete handle and confirmation dialog shared with the inspector delete action; verify cancel leaves the revision unchanged and confirm is undoable.

## 3. Documentation and integration

- [x] 3.1 Document the viewport selection and mouse editing controls in `README.md`, including the safety behavior; verify the documented steps match the implemented controls.
- [x] 3.2 Run `cargo test --locked` and `openspec validate mouse-object-gizmos --strict`; verify both succeed.

## Manual verification

- Open a track, switch to **Objects**, and left-click a visible object mesh. The object, list row, inspector, and gizmo should select together.
- In **Move**, drag one colored arrow. Only that coordinate should change and Undo should revert one step. Repeat with **Rotate** rings.
- Press and release a handle without moving; the revision and status should stay unchanged.
- Start a drag and press Escape; the object should keep its committed transform.
- Click the red **×** handle, cancel the dialog, then repeat and confirm. Undo should restore the object.
- Orbit, pan, and zoom while hovering an object; the transform should not change.
