# Tasks

## 1. Static mesh editing

- [x] 1.1 Decode position, face and corner IDs. Test stable pagination, seams, count limits and unsupported physics articles.
- [x] 1.2 After 1.1, implement bounded vertex moves and triangle add, replace and remove operations. Test invalid references, degeneracy, normals and empty results.
- [x] 1.3 After 1.2, create private CRP assets and retarget SCN records. Verify budgets, untouched sibling placements and binding recovery on undo.

## 2. Editor integration

- [x] 2.1 After group 1 and `add-mcp-edit-history`, register `edit_mesh` and document requests in README. Exercise discovery and examples over streamable HTTP including stale contexts, no-ops, undo, redo and rollback.
- [x] 2.2 After 2.1, stage and reopen two previously shared placements with only one reshaped. Verify dirty state, rejection of partial saves and unchanged source files.

## 3. Regression

- [x] 3.1 After group 2, run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-mesh-editing --strict`. Verify all succeed.

Automated verification on 2026-12-15: 551 tests passed, 17 opt-in tests skipped; the locked release build and strict change validation passed on the same editor source. This does not satisfy manual tasks.
