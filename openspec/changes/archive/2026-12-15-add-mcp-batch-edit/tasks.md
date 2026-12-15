# Tasks

## 1. Commit heterogeneous MCP edits atomically

- [x] 1.1 After `add-mcp-edit-history`, extract reversible preparation for the six operations with working-state validation and compound history replay. Test forward and reverse replay against equivalent standalone operations.
- [x] 1.2 After 1.1, add envelope and aggregate limits, atomic publication, indexed errors and ordered results. Document the allowlist and an example. Verify the documented request over HTTP and inspect its one history entry.
- [x] 1.3 After 1.2, test mixed edits, repeated targets, linked groups, camera selection races, mid-batch failure with redo pending, net cancellation, 256/257 limits and rejected side effects over HTTP.

## 2. Regression

- [x] 2.1 After group 1, verify `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-batch-edit --strict` all pass.

Automated verification on 2026-12-15: 551 tests passed, 17 opt-in tests skipped; the locked release build and strict change validation passed on the same editor source. This does not satisfy manual tasks.
