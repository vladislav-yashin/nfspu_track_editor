# Tasks

## 1. Capture the live editor viewport through MCP

- [x] 1.1 Define shared bounded PNG and MCP image responses with pixel, size and orientation fixtures. Check PNG round-trip and oversized input rejection.
- [x] 1.2 After 1.1, connect the UI queue to the final viewport pass with revision checks, clipping, cancellation and renderer cleanup. Register and document the tool. Test artificial delayed frames and a disconnected client.
- [x] 1.3 After 1.2, test transport metadata, DPI, vertical orientation, overlays, stale replies, failure recovery and preservation of editor state.
- [x] 1.4 After 1.3, manually compare a live capture after a move and texture replacement with the visible viewport at two DPI scales and confirm panels and dialogs are excluded.

## 2. Regression

- [x] 2.1 After group 1, verify `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-viewport-screenshot --strict` all pass.

Automated verification on 2026-12-15: 551 tests passed, 17 opt-in tests skipped; the locked release build and strict change validation passed on the same editor source. This does not satisfy manual tasks.

Manual Windows verification on 2026-12-15: at 100% and 125% scaling, imported a textured marker in Coastal, moved it, and replaced its 64x64 cyan/blue texture with gold/purple. Compared both MCP captures with the visible editor viewport: the placement and replacement matched, with no sidebars, toolbar or status bar in the PNG. The Add object dialogue returned capture_unavailable without pixels at both scales; at 125%, closing it restored a byte-identical capture. Undid the three edits and returned to Alps without saving.

## Live verification (2026-12-19)

At effective egui scales of 1.0 and 1.1 (Windows display settings unchanged), the 742 x 667 and 691 x 653 captures matched the live viewport after moving the import and replacing its texture. Both included the gizmo and excluded side panels. The creation dialog produced capture_unavailable without image data. Capture resumed after dismissal.
