# Tasks

## 1. Implementation and focused checks

- [ ] 1.1 Expose a catalogue snapshot and a read-only load policy. Test mixed-case stock IDs, declared names, conflicts, no installation and a pending recovery journal against temporary fixtures.
- [ ] 1.2 Wire both schemas to the UI command bridge and share desktop preview commit and reset logic. Test stale requests, dirty edits, busy sessions, cancellation and failed GL preparation.
- [ ] 1.3 Document the request sequence and automate context, history, stale ID and source hash checks.

## 2. Verification

- [ ] 2.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-track-selection --strict`.
- [ ] 2.2 Manual user check. Exercise an empty session and a clean switch in the running editor and check visible geometry and reset selection.
