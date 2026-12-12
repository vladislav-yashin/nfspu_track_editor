# Tasks

## 1. Resolve line data

- [x] 1.1 Test explicit and derived generated lines against both staged LSP files with a nonzero start.
- [x] 1.2 Test installed role and stock resolution, missing files, bad headers, malformed pairs, count mismatch and non-finite points.

## 2. MCP read

- [x] 2.1 Register the read and verify stale context, read-only state and a backward set/read/undo sequence.
- [ ] 2.2 Document coordinate and order conventions and verify the README example against a generated fixture.

## 3. Integration

- [ ] 3.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-racing-line-read --strict`. Verify all succeed.
