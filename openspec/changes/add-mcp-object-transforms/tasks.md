# Tasks

## 1. GEOM placement editing

- [x] 1.1 Extend transform history and SCN token serialization. Test uniform legacy records, version 5 XYZ, invalid scale and rotated normals.
- [ ] 1.2 After 1.1, implement group cloning with shared assets. Verify independent transforms, identity after redo and no partial clone on failure.
- [ ] 1.3 After 1.2, reuse collision patches for vertical snapping. Test stacked surfaces, missing hits, rotated bounds and unchanged height.

## 2. Editor integration

- [ ] 2.1 After group 1 and `add-mcp-edit-history`, register `scale_object`, `duplicate_object` and `snap_object_to_ground` and document requests in README. Exercise discovery and examples over streamable HTTP including stale contexts, no-ops, undo, redo and rollback.
- [ ] 2.2 After 2.1, stage and reopen a scaled clone on a raised patch. Verify dirty state, rejection of partial saves and unchanged source files.

## 3. Regression

- [ ] 3.1 After group 2, run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-object-transforms --strict`. Verify all succeed.
