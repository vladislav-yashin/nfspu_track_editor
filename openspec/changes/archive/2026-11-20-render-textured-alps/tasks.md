# Tasks

## 1. Track import

- [x] 1.1 Carry the decoded FSH entries and CRP material bindings into the preview. Verify that representative world and placed scenery materials resolve to their named textures and that a missing entry can be distinguished from an untextured material.

## 2. Viewport rendering

- [x] 2.1 Add UVs, texture uploads, and batched draws for world geometry and placed instances. Open the installed Alps track and check road markings, terrain, and scenery at different zoom levels for correct texture placement and repetition.
- [x] 2.2 Render alpha cutouts and shaded fallback surfaces, and show a diagnostic for unresolved references. Verify that geometry behind a cutout remains visible and that an unresolved entry in an isolated fixture leaves the rest of the scene usable.
- [x] 2.3 Release OpenGL textures and buffers on replacement, failed initialization, and shutdown. Exercise repeat opens and a failed open, then check that the active scene still renders after the failure.
- [x] 2.4 Update the README viewport description and verify that it matches the default rendering and fallback behavior.

## 3. Integration verification

- [x] 3.1 Orbit, pan, and zoom around Alps, select and focus a camera, and move it and undo the edit while the viewport is textured. Confirm that an invalid installation leaves the active preview intact.
- [x] 3.2 Run `cargo test --locked` and `openspec validate render-textured-alps --strict`.
