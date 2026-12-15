# Tasks

## 1. Traverse one shared history entry through MCP

- [x] 1.1 Document the common mutation contract and expose history availability and share UI transition cleanup across toolbar and MCP requests. Verify the same draft cleanup and flags after local and remote changes.
- [x] 1.2 After 1.1, add bounded UI dispatch, target checks, typed tool results and context fields. Document boundary and retry semantics. Test a stale request and a successful transition over HTTP.
- [x] 1.3 After 1.2, exercise the HTTP endpoint with interleaved manual and remote edits, a split import, dirty state, empty stacks, redo invalidation, cancellation and document replacement.

## 2. Regression

- [x] 2.1 After group 1, verify `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-edit-history --strict` all pass.

Automated verification on 2026-12-15: 551 tests passed, 17 opt-in tests skipped; the locked release build and strict change validation passed on the same editor source. This does not satisfy manual tasks.
