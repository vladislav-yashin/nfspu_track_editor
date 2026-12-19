# Tasks

## 1. Implementation and focused checks

- [x] 1.1 Expose a catalogue snapshot and a read-only load policy. Test mixed-case stock IDs, declared names, conflicts, no installation and a pending recovery journal against temporary fixtures.
- [x] 1.2 Wire both schemas to the UI command bridge and share desktop preview commit and reset logic. Test stale requests, dirty edits, busy sessions, cancellation and failed GL preparation.
- [x] 1.3 Document the request sequence and automate context, history, stale ID and source hash checks.

## 2. Verification

- [x] 2.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-track-selection --strict`.
- [x] 2.2 Manual user check. Exercise an empty session and a clean switch in the running editor and check visible geometry and reset selection.

Automated verification on 2026-12-15: 551 tests passed, 17 opt-in tests skipped; the locked release build and strict change validation passed on the same editor source. This does not satisfy manual tasks.

Manual Windows MCP verification: opened Alps from a running empty editor with a discovered installation. The c91d017 release switched cleanly from Alps to Coastal with an object selected and untouched, showed Coastal geometry, created a fresh document at revision zero, and cleared selection and history. On Coastal, typing a coordinate without Apply returned editor_busy and kept the draft and document intact. Deselecting cancelled the draft; the editor then switched back to Alps. No game files were saved.

## Live verification (2026-12-19)

The empty session reported no installation. Switching from Alps to Autobahn with object 3 selected cleared selection and history. Changing an unapplied X field blocked the next switch with editor_busy. Restoring the field allowed a direct switch to Canyon and cleared selection. Geometry and camera counts changed on each switch. The status bar matched MCP object counts for Alps (1,684), Autobahn (1,247) and Canyon (1,513).
