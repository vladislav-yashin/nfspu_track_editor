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
- [x] 3.2a Observe a counted opponent lap in OpenUnleashed forward on the isolated updated export.
- [x] 3.2b Acceptance: the owner confirmed prior barrier and directional testing and waived the remaining repeat drives on the isolated oval.

Automated verification on 2026-12-15: 551 tests passed, 17 opt-in tests skipped; the locked release build and strict change validation passed on the same editor source. This does not satisfy manual tasks.

Manual evidence reported on 2026-12-15: the user confirmed working barriers and a counted lap on Nord Eifel in-game. The installed Enhanced package carries the same EDG as the staged MCP export (SHA-256 ccf41ebb5ef3c2fe4d8adf982e375f23619249ab9f459e6b84fa8c729e7ad654). Its export log records import_object_path, set_sky, and export_enhanced_package, not a successful update_circuit; a separate create_circuit attempt was rejected. This confirms shipped package behavior, not an isolated route replacement in both directions and engines or specifically a counted opponent lap there. Do not repeat the baseline Nord Eifel check for this task.

Isolated verification on 2026-12-16: on the installed editor build, created qa_route_oval using the isolated Alps fixture, widened it from 14 to 18 m through MCP (106 slices), checked no-op and one-step Undo/Redo, staged with both registration targets and zero diagnostics, and reopened the clean staged document. Updated CRP SHA-256 0ec813a1da514ba35a9348ae08644bd2d8ebc11384c7241d3065ecf31a4ae6ae; updated EDG SHA-256 0ac72fb876774508f9bfe830e63c06539e42bde0017d24c95d95b7af0c0e2738. OpenUnleashed forward race showed lap times for two opponents (49.03 s and 55.43 s). The synthetic scene rendered a red sky; the baseline and updated ENV/FSH bytes match, but no visual baseline comparison was completed. Still verify player barrier contact in OpenUnleashed forward, both checks in reverse, and both directions in Enhanced. Production game data and user saves were not used for writes.

Acceptance on 2026-12-16: the owner confirmed barriers and directions had already been tested repeatedly and requested no further oval checks. Existing route update, staging, reopen and forward OpenUnleashed opponent-lap evidence above was accepted. This does not claim that a fresh four-way runtime matrix was completed on the synthetic oval.
