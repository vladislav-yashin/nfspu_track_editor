# Tasks

## 1. Extract the GLB import dialog

- [x] 1.1 Move the picker request, draft, modal, and temporary preview state into `app::glb_import`. Wire the existing Objects button and frame call to the submodule. Check the diff for preserved widget IDs, input defaults, material bindings, diagnostics, and document ID and revision checks.
- [x] 1.2 Move temporary preview cleanup behind the submodule boundary. Check the frame, successful track switch, and shutdown call sites against the current cleanup order. Keep the main viewport refresh tied to document import generation.

## 2. Verify editor behavior

- [x] 2.1 In the editor with isolated game data, verify that a valid GLB opens the preview and that changing an available material binding refreshes it. Cancel and reopen without changing document history. Import and place a model and verify its selection, viewport visibility, and one-step undo and redo. Confirm a stale draft cannot commit, and exercise changing tracks and exiting with a preview open.
- [x] 2.2 Run `cargo test --locked`, `cargo build --release --locked`, and `openspec validate extract-glb-import-dialog --strict` before marking the change complete.
