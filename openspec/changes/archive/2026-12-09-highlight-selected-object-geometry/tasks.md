# Tasks

## 1. Carry selection into scene drawing

- [x] 1.1 Extend the draw input in `src/app.rs` and `src/viewport.rs` with per-instance selection. Add a regression check with two placement IDs sharing one mesh key. Verify only the selected ID is flagged in Objects mode and neither is flagged outside it or in asset previews.

## 2. Tint the selected surfaces

- [x] 2.1 Apply the active palette accent to selected fragments within the material shader. Verify textured and untextured parts in both themes, including a cutout and geometry partially hidden behind another placement.
- [x] 2.2 Verify selection from the list and the viewport, switching between placements, clearing selection, deletion and leaving and returning to Objects mode. Confirm selection alone preserves dirty state and undo history.
- [x] 2.3 Move and rotate a selected model-group member. Verify the tint follows its displayed transform through drag, cancellation and commit, and siblings retain their ordinary appearance.

## 3. Integration checks

- [x] 3.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate highlight-selected-object-geometry --strict`. Verify all three succeed.
