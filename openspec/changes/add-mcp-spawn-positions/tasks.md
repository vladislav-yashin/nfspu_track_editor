# Tasks

## 1. Evidence required before implementation

- [ ] 1.1 Manual user confirmation in both engines is mandatory before any implementation. Compare a baseline with two independently changed slots at the same start, route and racer count. Record player and opponent positions and headings at spawn in both directions, including a banked start.
- [ ] 1.2 Document the confirmed resource fields, limits, hashes and engine builds. Verify that both engines consume the layout. Leave all implementation tasks blocked if this cannot be demonstrated.

## 2. Verified layout support

- [ ] 2.1 Only after evidence passes, model directional starting grid slots and test valid and invalid slot boundaries including start changes.
- [ ] 2.2 Stage and reparse verified resource fixtures. Check preservation of the other direction, unchanged defaults and rejection of incompatible route changes.

## 3. MCP integration

- [ ] 3.1 Register `set_spawn_positions` and test revision conflicts, unsupported targets, atomic rejection, no-op, Undo and Redo.
- [ ] 3.2 Document verified modes and limits and run the example on a staged and reopened synthetic circuit.

## 4. Integration

- [ ] 4.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-spawn-positions --strict`. Verify all succeed.
- [ ] 4.2 Manual verification by the user with isolated data. Repeat the confirmed comparison with editor-staged output. Record actual race behavior and resource hashes.
