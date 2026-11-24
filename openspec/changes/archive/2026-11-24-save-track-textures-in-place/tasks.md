# Tasks

## 1. Save textures with track edits

- [x] 1.1 Persist changed FSH bytes through the existing per-file save workflow. Verify replacement, a repeated save, Undo and Redo, an external file conflict, and retry after the conflict is resolved.
- [x] 1.2 Wire installed texture state into Save changes and track switching while keeping staging independent. Verify that saving remains possible after staging, staging remains possible after saving, and a saved texture-only edit does not prompt on track switch. Document both actions in the README.

## 2. Verify the integrated save

- [x] 2.1 Save a replaced shared texture in an isolated game-data copy and reopen the same track. Verify the installed FSH contains the replacement and that Undo followed by a second save restores the original archive.
- [x] 2.2 Run `cargo test --locked` and `openspec validate save-track-textures-in-place --strict`.
