# Tasks

## 1. Capture the live editor viewport through MCP

- [ ] 1.1 Define shared bounded PNG and MCP image responses with pixel, size and orientation fixtures. Check PNG round-trip and oversized input rejection.
- [ ] 1.2 After 1.1, connect the UI queue to the final viewport pass with revision checks, clipping, cancellation and renderer cleanup. Register and document the tool. Test artificial delayed frames and a disconnected client.
- [ ] 1.3 After 1.2, test transport metadata, DPI, vertical orientation, overlays, stale replies, failure recovery and preservation of editor state.
- [ ] 1.4 After 1.3, manually compare a live capture after a move and texture replacement with the visible viewport at two DPI scales and confirm panels and dialogs are excluded.

## 2. Regression

- [ ] 2.1 After group 1, verify `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-viewport-screenshot --strict` all pass.
