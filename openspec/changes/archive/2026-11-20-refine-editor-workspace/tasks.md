# Tasks

## 1. Workspace and scene navigation

- [x] 1.1 Build the editor shell, shared styling, and header actions. On Windows, verify that the active track is distinct from the picker candidate and that track opening, Undo, Redo, and staged export fit at the default and minimum window sizes.
- [x] 1.2 Give the Cameras and Objects lists the height available in the scene panel. On Alps, verify that object rows lead with the name and still identify source and ID, that name and ID filters work, and that picking in the viewport updates the matching row without resetting the filter.

## 2. Inspector and viewport controls

- [x] 2.1 Render the same inspector in the wide dock and compact inspector. On Alps, verify that an object and a camera each show the expected properties, that an object coordinate can be applied and undone, and that resizing across layouts preserves the selection and a pending draft. Verify that the compact inspector can open, scroll, and close at 750 × 480 logical points.
- [x] 2.2 Move Focus and object Move and Rotate controls beside the viewport and update the README's editing instructions. Verify that list selection and viewport selection identify the same item, Focus centers the selected item, the gizmos remain usable, and the compact inspector and text fields do not pass input through to picking, gizmos, or WASD movement.

## 3. Diagnostics and MCP

- [x] 3.1 Expose operation results, texture diagnostics, and MCP controls from the workspace footer. Verify that an unresolved reference can be inspected by name, that MCP status and existing actions are discoverable without a selection, and that neither surface displaces the inspector fields. Update the README's track opening, staged export, texture diagnostics, and MCP instructions to match.

## 4. Integration

- [x] 4.1 Run `cargo test --locked`. On an isolated Alps installation, complete the find by name or ID, select, focus, adjust one coordinate, undo, and redo sequence at both the default and minimum window sizes. Verify that staged export is reachable and uses a separate staging folder. Reset the Computer Use session after the last UI check.
- [x] 4.2 Run `openspec validate refine-editor-workspace --strict` and mark tasks complete only after their acceptance checks pass.
