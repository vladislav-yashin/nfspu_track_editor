# Tasks

## 1. Implementation and focused checks

- [x] 1.1 Expose a catalogue snapshot and a read-only load policy. Test mixed-case stock IDs, declared names, conflicts, no installation and a pending recovery journal against temporary fixtures.
- [x] 1.2 Wire both schemas to the UI command bridge and share desktop preview commit and reset logic. Test stale requests, dirty edits, busy sessions, cancellation and failed GL preparation.
- [x] 1.3 Document the request sequence and automate context, history, stale ID and source hash checks.

- [x] 1.4 Allow untouched inspector selections, protect unapplied edits and update counts on successful opens. Cover both paths with regression tests.

## 2. Verification

- [x] 2.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-track-selection --strict`.
- [x] 2.2 Manual user check. Exercise an empty session and a clean switch in the running editor and check visible geometry and reset selection.

## Live verification (2026-12-19)

The empty session reported no installation. Switching from Alps to Autobahn with object 3 selected cleared selection and history. Changing an unapplied X field blocked the next switch with editor_busy. Restoring the field allowed a direct switch to Canyon and cleared selection. Geometry and camera counts changed on each switch. The status bar matched MCP object counts for Alps (1,684), Autobahn (1,247) and Canyon (1,513).
