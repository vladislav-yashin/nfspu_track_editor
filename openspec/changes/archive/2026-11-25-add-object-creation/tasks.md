# Tasks

## 1. Library assets and viewport meshes

- [x] 1.1 Add a `LibraryAsset` model and collect drawable, non-zero-tag assets from the CRP library, verifying a unit test covers filtering, fallback names, and tag deduplication
- [x] 1.2 Store the asset list on `Document` and expose creation availability, verifying document tests cover tracks with and without a forward scene and assets
- [x] 1.3 Make the viewport and texture catalog include all drawable library articles, then run the existing viewport and texture tests to confirm no regressions

## 2. Creation state, history, and SCN save

- [x] 2.1 Add the created-object state and a document creation method with finite-value, rotation-normalization, and asset-tag validation, verifying tests cover success, invalid input, and unavailable creation
- [x] 2.2 Wire creation into the shared `Edit::Object` history so Undo hides and Redo restores the same ID and transform, verifying a document test covers the full cycle and unsaved-change state before the first save
- [x] 2.3 Append generated GEOM records in `write_scn`, choosing the existing version and line ending, and verify tests cover v4 and v5 records, save after Undo, byte preservation, and reopen
- [x] 2.4 Run `cargo test --locked` and confirm the new document and scene-writer tests pass with the existing save tests

## 3. Editor workspace

- [x] 3.1 Add the Objects-mode creation action and dialog with searchable assets, editable position and rotation, context defaults, and unavailable-state explanation, verifying the dialog path compiles and its parsing helpers are tested
- [x] 3.2 Select, reveal, and refresh the created object after creation while preserving the shared history and stale-draft behavior, verifying the create-undo-redo flow manually in the editor
- [x] 3.3 Update the README object-editing section with creation, defaults, limitations, and undo/save behavior, verifying the documented steps match the shipped controls

## 4. MCP parity

- [x] 4.1 Add the `list_track_assets` tool with document context, availability, and asset entries, verifying the endpoint test asserts the response shape and empty/unavailable cases
- [x] 4.2 Add the `create_object` tool with revision checks, asset validation, optional rotation, and structured errors, verifying endpoint tests cover success, conflict, invalid tag, and repeat requests
- [x] 4.3 Update the README MCP section with the new tools and a request example, verifying the documented arguments match the tool schema
- [x] 4.4 Run `cargo test --locked` and confirm the existing MCP object and texture tests still pass alongside the creation tests

## 5. Integration verification

- [x] 5.1 Run `openspec validate add-object-creation --strict` and fix any artifact or scenario warnings
- [x] 5.2 Run `cargo build --release --locked` after all changes
- [x] 5.3 Verify on an isolated game-data copy that a created library asset appears in the viewport, saves to the forward scene, reopens with the same transform, and disappears after Undo and Save
- [x] 5.4 Confirm the source installation remains unchanged and staged verification data stays outside version control

## 6. Creation preview

- [x] 6.1 Add mesh framing and rotating model output to the viewport preview API, verifying the code compiles and the framing uses the asset's transformed bounds
- [x] 6.2 Render the selected asset beside the asset list in the creation dialog and spin it continuously while the dialog is open, verifying the create dialog opens and the preview animates
- [x] 6.3 Show a placeholder when no asset is selected or no preview can be framed, verifying the dialog remains usable
- [x] 6.4 Update the README creation steps to describe the auto-rotating preview
- [x] 6.5 Run `cargo test --locked`, `cargo fmt --check`, `openspec validate add-object-creation --strict`, and `cargo build --release --locked`, then verify in the editor that the preview rotates and changes with the selected asset
- [x] 6.6 Size the asset list from the available dialog height so several entries are visible together, verifying a long list scrolls without hiding the preview or transform fields
- [x] 6.7 Narrow the dialog to a compact 520-point layout with a 330-point list and 160 by 180 preview, keep the list column about 45% of the window height within 220 to 400 points even for short lists, and verify at least eight complete rows fit at the default window size

## Workflow follow-up

- Archive the change after review and verification, then sync the delta specs and run `openspec validate --specs --strict`.
