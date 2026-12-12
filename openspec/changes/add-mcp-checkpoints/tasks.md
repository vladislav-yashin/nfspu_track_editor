# Tasks

## 1. Evidence required before implementation

- [ ] 1.1 Manual user confirmation in both engines is mandatory before any implementation. Compare two isolated layouts across both directions. Record a valid lap, a missed gate and a wrong-order crossing, showing that the altered gate order controls progression independently of the finish trigger.
- [ ] 1.2 Document the confirmed resource fields, limits, hashes and engine builds. Verify that both engines consume the layout. Leave all implementation tasks blocked if this cannot be demonstrated.

## 2. Verified layout support

- [ ] 2.1 Only after evidence passes, model directional ordered checkpoint gates and test valid and invalid gate boundaries including start changes.
- [ ] 2.2 Stage and reparse verified resource fixtures. Check preservation of the other direction, unchanged defaults and rejection of incompatible route changes.

## 3. MCP integration

- [ ] 3.1 Register `set_checkpoints` and test revision conflicts, unsupported targets, atomic rejection, no-op, Undo and Redo.
- [ ] 3.2 Document verified modes and limits and run the example on a staged and reopened synthetic circuit.

## 4. Integration

- [ ] 4.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-checkpoints --strict`. Verify all succeed.
- [ ] 4.2 Manual verification by the user with isolated data. Repeat the confirmed comparison with editor-staged output. Record actual race behavior and resource hashes.
