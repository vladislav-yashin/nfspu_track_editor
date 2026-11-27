# Tasks

## 1. Route gameplay model

- [x] 1.1 Add optional surface assignments, start position, direction, racing lines, and barrier configuration to the circuit route with defaults that preserve current behavior; verify existing route tests pass and new parsing tests cover omitted, valid, and invalid fields.
- [x] 1.2 Generate one road material per requested surface type by cloning the template material and setting the flags nibble; verify the collision grid reports the requested type for each section and rejects an unknown type.
- [x] 1.3 Generate start scenes with a trigger at the requested start position and direction; verify both generated scenes parse and the resolved start slice matches the first route sample.
- [x] 1.4 Generate forward and backward racing lines from explicit or derived data; verify both `.lsp` files have the expected point count and closed-loop shape.
- [x] 1.5 Generate barrier configuration for side offsets, gaps, and wall materials; verify the EDG record count and material bytes match the request and that a gap produces no record.
- [x] 1.6 Document the new route fields and their defaults in `README.md`; verify the documented examples preserve existing route behavior when fields are omitted.

## 2. Batch collision-edge editing

- [x] 2.1 Add batched edge replacement to the collision-edge model and document edit history; verify valid replacements are applied together and one Undo restores every previous record.
- [x] 2.2 Validate the complete batch before mutation and preserve the EDG header, record order, and untouched bytes; verify a batch with one invalid record changes nothing and an untouched file remains byte-identical.
- [x] 2.3 Add MCP list and batch-replace edge operations with revision checks and structured record errors; verify the integration test applies a batch, returns every affected ID, and rejects a stale revision.

## 3. Collision probe

- [x] 3.1 Add the pinned `nfs-physics` dependency at the same revision as `nfs-assets` and `nfs-formats`; verify `cargo check --locked` succeeds without duplicate-version warnings for the physics crate.
- [x] 3.2 Build the collision grid, wall set, and track tree from the active track's CRP and EDG data in the engine insertion order; verify a fixture produces the expected patch and wall candidates.
- [x] 3.3 Implement point and car-box sweep probes with reason codes for wall contact, on-road suppression, missing start patch, push-target patch, and no contact; verify each reason with a focused test.
- [x] 3.4 Add the MCP collision probe operation; verify it returns the edge ID, material, patch flags, contact point, and reason without changing the document revision.
- [x] 3.5 Document the probe inputs, result fields, and its limits as a model of the pinned engine in `README.md`; verify the documented example uses placeholders and matches the response schema.

## 4. MCP gameplay tools

- [x] 4.1 Add surface-map read and assignment tools with document/revision checks; verify a valid edit updates the map and one Undo restores it.
- [x] 4.2 Add start, direction, and racing-line tools; verify a valid change is reflected in the next staged package and an off-road start or invalid line returns the offending coordinate or point index.
- [x] 4.3 Add structured errors for all gameplay tools and verify every error leaves the document, history, and existing package unchanged.

## 5. Integration and verification

- [x] 5.1 Generate a circuit with mixed surface types, a configured barrier gap, an explicit start, and custom lines; verify the staged EDG, CRP, start scenes, and `.lsp` files round-trip in the editor.
- [x] 5.2 Verify the generated start grid and both racing lines in OpenUnleashed using isolated game data, if an installation is available; record the observed result and note any unavailable check.
- [x] 5.3 Run `cargo test --locked` and verify surface, edge-batch, start, line, and probe tests pass.
- [x] 5.4 Run `cargo build --release --locked` and verify the release binary builds.

The isolated OpenUnleashed 0.1.5 run at revision `f5ad09fe` used two opponents and the staged `gameplay_oval` package. Both start scenes resolved to the new slice-table origin. The player grid placed at slice 1 forward and slice 103 backward on the 106-slice circuit. Both runs loaded all 106 racing-line points and counted one lap for each opponent. The original PC engine check remains unverified.

## Workflow follow-up

- Run `openspec validate edit-track-gameplay-data --strict` before closing the change.
- Archive the change after implementation and verification are complete.
