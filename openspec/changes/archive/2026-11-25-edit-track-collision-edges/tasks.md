# Tasks

## 1. Load and serialize EDG records

- [x] 1.1 Discover the optional EDG with its original filename casing and load its raw bytes and indexed records into the active document. Verify track opening with an EDG, without an EDG, and with duplicate records.
- [x] 1.2 Validate endpoint edits and serialize changed fields at their original offsets. Verify a byte-identical untouched export, a material edit that changes only one byte, and an endpoint edit that preserves all unrelated fields and records. Cover duplicate and degenerate records, nonzero upper tag bytes, and overlong or non-finite endpoint edits.

## 2. Inspect and edit edges

- [x] 2.1 Add a toggleable overlay and edge selection in the viewport. Verify ordered endpoints, material labels, effective positions for collapsed records, diagnostics for filtered records, and usable track controls when EDG is absent.
- [x] 2.2 Add endpoint and material controls with an explicit Apply action. Verify one history entry per effective commit, no change on invalid input, and matching overlay and inspector state after Undo and Redo. Verify confirmation before switching tracks with edge edits that differ from the source.

## 3. Publish staged snapshots

- [x] 3.1 Include EDG in the existing snapshot publication flow, including for tracks without an editable forward scene. Verify resource paths, undo and restaging, preservation of previous snapshots and the source EDG, and failure without a partial snapshot. Verify that **Save changes** leaves EDG untouched.
- [x] 3.2 Document the edge overlay, editing, staging, and isolated verification in the README. Verify the documented steps by editing, staging, and reopening an isolated track copy.

## 4. Verify collision behavior and release build

- [x] 4.1 Verify the staged endpoint change with a controlled wall crossing at a drivable boundary. Then verify it in OpenUnleashed using an isolated game-data copy and a replay whose baseline contacts the chosen edge. Compare wall contacts and vehicle traces across the baseline, staged EDG, and restored baseline using the same replay, executable, and run settings. Confirm the source file hashes are unchanged.
- [x] 4.2 Run `cargo test --locked`, `cargo build --release --locked`, and `openspec validate edit-track-collision-edges --strict`. Verify the release binary opens the overlay and stages a valid snapshot. Reset the Computer Use session after the final UI check if used.
