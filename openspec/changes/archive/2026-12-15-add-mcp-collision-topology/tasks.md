# Tasks

## 1. EDG history

- [x] 1.1 Model ordered records and test add, replace, nonadjacent delete, remapped selection and undo/redo.
- [x] 1.2 Serialize and reparse synthetic legacy tags and headers. Verify byte identity after undo and untouched survivor bytes after deletion.

## 2. Tools and staging

- [x] 2.1 Register both tools and test invalid mixed inputs, stale IDs, list and probe consistency with the existing atomic replacement test.
- [x] 2.2 Stage and reopen edited fixtures. Check barrier diagnostics still gate publication and source hashes remain unchanged.
- [x] 2.3 Document revision-scoped IDs and verify examples using a fresh list after deletion.

## 3. Integration

- [x] 3.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-collision-topology --strict`. Verify all succeed.

Automated verification on 2026-12-15: 551 tests passed, 17 opt-in tests skipped; the locked release build and strict change validation passed on the same editor source. This does not satisfy manual tasks.
