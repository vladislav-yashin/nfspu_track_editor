# Tasks

## 1. Render-method stream binding

- [x] 1.1 Resolve per-method stream-slot bindings from the track CRP: collect the kind-to-slot mapping of each render method from the native primitives that use it, require consistent evidence, require VT and UV bindings, and cross-check every slot against the method's key table. Test `Opaque` (DF=9, UV=10, VT=11, NM=8), `FullAmbient` (UV=8, VT=9, no DF) and methods with missing or inconsistent evidence.
- [x] 1.2 After 1.1, bind `primitive_parts` and `primitive_bytes` to the material's render method through the production callers: `append_assets` alpha-mode templates, `private_article_parts` reused materials and `static_circuit` surface materials. Omit a kind the method cannot bind only when the material's built options do not consume it, and reject the export with a specific diagnostic otherwise. Test `Opaque` byte-compatibility, `MASK` on `FullAmbient` slots and rejection of an incompatible pair.
- [x] 1.3 After 1.2, verify every staged primitive's stream descriptors against its material's render-method key table during export and document the new diagnostics. Test that the pre-fix packing (fixed `Opaque` slots on a `FullAmbient` material) is rejected by the verification.

## 2. Verification

- [x] 2.1 After group 1, run `cargo fmt --all -- --check`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked` and `openspec validate fix-rmth-stream-binding --strict`. Verify all succeed.
- [x] 2.2 Manual verification by the user in Porsche v3.5 Enhanced with isolated data: re-export the Nordschleife asphalt GLB (`nord-asphalt.glb` from the 2026-12-13 MCP staging folder) with `alphaMode=MASK` unchanged and verify the race loads without manual CRP edits and that the player and opponents drive.

The user confirmed that the in-game checks passed.
