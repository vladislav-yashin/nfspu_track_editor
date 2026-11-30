# Proposal

## Why

The staging preflight rejects packages that run correctly in the game. Stock tracks keep their walls on the runoff several metres outside the road edge, which the barrier check reports as 650 missing barriers across a 325-section circuit. Similarly, every start slot is reported off-road because the height check compares the surface to the slot's 0.5 m spawn lift instead of the road under it.

## What Changes

- Accept a barrier record that crosses the section's outward ray within a corridor outside the road edge, at three sampled points, instead of requiring it exactly on the edge.
- When most section sides have no wall in that corridor, report one advisory warning instead of hundreds of errors: such a wall file belongs to another geometry and the engine rebuilds its cache from the track mesh. An empty wall file stays an error.
- Compare the start-slot surface height with the road under the slot instead of the lifted slot position.
- Stop staging a bare catalogue when the package has no registration manifest, so the preflight no longer demands a locale table the package does not ship.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `track-package-validation` widens barrier and start-grid checks so in-game-correct packages pass, while still reporting genuinely missing walls and off-road slots, and scopes registration checks to packages that ship registration data.

## Impact

`src/validation.rs` and the staging file set in `src/document.rs`. The staging gate keeps blocking real defects; circuit generation, export and registration are unchanged.
