# Tasks

## 1. Local materials

- [x] 1.1 After `add-mcp-mesh-editing`, resolve compatible textures and partition primitive bindings. Test isolated face and whole-object assignments and alpha rejection.
- [x] 1.2 After 1.1, implement corner UV changes and shared index separation. Test seams, repeat coordinates, duplicate corners and packing overflow.
- [x] 1.3 After 1.2, refresh visual bindings and object texture reads. Verify shared neighbors, FSH pixels and gameplay flags remain unchanged.

## 2. Editor integration

- [x] 2.1 After group 1 and `add-mcp-edit-history`, register `assign_texture` and `edit_uv` and document requests in README. Exercise discovery and examples over streamable HTTP including stale contexts, no-ops, undo, redo and rollback.
- [x] 2.2 After 2.1, stage and reopen a textured model with an isolated corner change. Verify dirty state, rejection of partial saves and unchanged source files.

## 3. Regression

- [x] 3.1 After group 2, run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-surface-materials --strict`. Verify all succeed.

Automated verification on 2026-12-15: 551 tests passed, 17 opt-in tests skipped; the locked release build and strict change validation passed on the same editor source. This does not satisfy manual tasks.
