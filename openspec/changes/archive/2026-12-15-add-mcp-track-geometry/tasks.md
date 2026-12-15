# Tasks

## 1. Geometry projection

- [x] 1.1 Compare authored and native slice projections against a banked fixture with a shifted start. Assert order, elevation and width.
- [x] 1.2 Project effective mesh and instance records. Reconstruct indexed polygons in tests and verify skipped primitives are reported.

## 2. MCP pages

- [x] 2.1 Expose bounded pages and test complete traversal, invalid bounds, edits between pages and read-only state.
- [x] 2.2 Document coordinate spaces, IDs and limits in the README and replay the example against a fixture.

## 3. Integration

- [x] 3.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-track-geometry --strict`. Verify all succeed.

Automated verification on 2026-12-15: 551 tests passed, 17 opt-in tests skipped; the locked release build and strict change validation passed on the same editor source. This does not satisfy manual tasks.
