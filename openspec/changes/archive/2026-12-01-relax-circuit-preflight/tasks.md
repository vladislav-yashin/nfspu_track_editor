## 1. Validation changes

- [x] 1.1 Replace the exact barrier match with an edge fast path plus a corridor check: a wall crosses the section's outward ray within the corridor at three points along the section. Report one advisory warning when the wall file does not follow the route, keep per-section errors for a local gap, and keep an error for an empty wall file. Add tests for all three cases.
- [x] 1.2 Compare the start-slot surface height with the road under the slot, not the spawn-lifted position. Add a test that accepts slots over a road lowered relative to the slot lift and keeps reporting an empty collision surface.
- [x] 1.3 Copy the catalogue and locale files only when the package carries a registration manifest. Add a test that a package without registration stages without a missing-locale finding.

## 2. Verification

- [x] 2.1 Confirm on the verified Brands Hatch Indy package that the barrier check reports one `barrier_coverage` warning, no errors, and that all eight start slots pass.
- [x] 2.2 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate relax-circuit-preflight --strict`.
