# Tasks

## 1. Resource preparation and document state

- [x] 1.1 Extract a shared preparation path that serializes the camera scene, forward SCN, CRP with appended imports, and FSH with appended import textures and current replacements. Verify the composed resources still match `Stage track` output for an imported fixture.
- [x] 1.2 Track saved imports, include imported placements in scene state, and remove the `staged_only` exclusion. Verify `has_unsaved_changes` is true after import, false after a successful save, and true again after Undo with tests.
- [x] 1.3 Include replacements for imported textures in the save-eligible texture state while keeping `export_textures` limited to original FSH entries. Verify a replacement on an imported object round-trips through save and Undo.

## 2. Transactional publication and recovery

- [x] 2.1 Add a file-transaction helper that prepares temporary files, writes a durable journal, creates backups, replaces all targets, and rolls back on failure. Verify unit tests cover success, conflict-before-write, and failure after one replacement.
- [x] 2.2 Add interrupted-save recovery before a track is read and cover journal cleanup, missing backups, and recovery failure. Verify a simulated interrupted save restores every previous file and a successful save leaves no journal or backups.
- [x] 2.3 Replace the per-file save path with the transaction, update `SaveReport`, and update existing conflict/partial-save tests to assert all-or-nothing behavior. Verify `cargo test --locked` passes.

## 3. Imported save behavior

- [x] 3.1 Save imported CRP articles, FSH entries, and SCN placements in place and verify reopening the track resolves the asset, textures, and placement without staging.
- [x] 3.2 Verify Undo and Redo after an in-place import save add and remove the imported resources, and that a later unrelated save preserves previously saved imports.
- [x] 3.3 Update the MCP import test and document save state. Verify Save changes is enabled for an import-only change and reports the saved files.

## 4. Editor workflow and documentation

- [x] 4.1 Update the header actions, tooltips, and status messages for transactional saving while leaving Stage track available. Verify Save is enabled for import-only changes and Stage does not clear unsaved state.
- [x] 4.2 Update README guidance for saving imports in place, transactional failure behavior, recovery, and the remaining staging workflow. Verify the documented workflow matches the UI.

## 5. Verification

- [x] 5.1 Run `cargo test --locked`, `cargo build --release --locked`, and `openspec validate transactional-save-changes --strict`.
- [x] 5.2 Verify an imported object saved in place in an isolated Alps game-data copy in OpenUnleashed with the matched replay procedure, then confirm the source installation and staged snapshots are unchanged. Verified: the candidate rendered the imported asset, the recorded vehicle trace matched the baseline, and the source copy hashes stayed unchanged.

## Workflow follow-up

- Archive the change after the project's review requirements are satisfied.
- Run `openspec validate --specs --strict` after syncing the delta spec.
