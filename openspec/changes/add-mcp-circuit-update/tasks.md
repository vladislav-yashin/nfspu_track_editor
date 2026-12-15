# Tasks

## 1. Regeneration

- [x] 1.1 Extract a detached road rebuild and test widened, banked and resized routes against generated geometry and collision.
- [x] 1.2 Preflight dependencies. Test incompatible lines, indexed surfaces, edge overrides, visual coverage and unrelated placement preservation.

## 2. Commit and stage

- [x] 2.1 Implement the typed call and verify no-op, concurrent revision change, single-step Undo and Redo with probes.
- [x] 2.2 Stage and reopen an updated circuit. Compare both lines, start scenes, map, EDG, marker, registration and untouched resource hashes.
- [x] 2.3 Document the request and conflict policy and run the README example on a generated fixture.

## 3. Integration

- [x] 3.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-circuit-update --strict`. Verify all succeed.
- [ ] 3.2 Manual verification by the user with isolated data. Confirm both directions in Enhanced and OpenUnleashed with working barriers and a counted opponent lap.

Automated verification on 2026-12-15: 551 tests passed, 17 opt-in tests skipped; the locked release build and strict change validation passed on the same editor source. This does not satisfy manual tasks.
