# Tasks

## 1. Terrain heights

- [x] 1.1 After `add-mcp-mesh-editing`, expose eligible boundaries and world-space vertices. Test imported tiles and ambiguous or drivable exclusions.
- [x] 1.2 After 1.1, build seam sets and apply bounded absolute heights. Test incomplete neighbors, singular transforms, malformed heights and conflicting targets.
- [x] 1.3 After 1.2, update normals, bounds and viewport buffers. Check matching seams on rotated tiles and compare gameplay bytes before and after.

## 2. Editor integration

- [x] 2.1 After group 1 and `add-mcp-edit-history`, register `edit_terrain` and document requests in README. Exercise discovery and examples over streamable HTTP including stale contexts, no-ops, undo, redo and rollback.
- [x] 2.2 After 2.1, stage and reopen a pair of tiles meeting at the requested world height. Verify dirty state, rejection of partial saves and unchanged source files.

## 3. Regression

- [x] 3.1 After group 2, run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-terrain-editing --strict`. Verify all succeed.

Automated verification on 2026-12-15: 551 tests passed, 17 opt-in tests skipped; the locked release build and strict change validation passed on the same editor source. This does not satisfy manual tasks.
