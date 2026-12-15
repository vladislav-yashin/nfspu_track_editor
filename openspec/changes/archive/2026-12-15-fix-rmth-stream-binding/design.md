# Design

## Context

`primitive_bytes` (`src/crp_export.rs`) writes the stream descriptors of every new primitive with the fixed slots 9 (DF), 10 (UV), 11 (VT) and 8 (NM). Those are indices of the `Opaque` key table. A stream descriptor's slot is an index into the render method's key table — every op key of the `RMth` record, sorted and de-duplicated, as `nfs_formats::crp::RenderMethod::resolve` documents for the native lookup at 0x44A220. Materials cloned from a cutout template keep the template's render method, so a `MASK` material that resolves to `FullAmbient` (ten keys, UV=8, VT=9, no DF key) receives descriptors for indices 10 and 11 that read past the table; the repeated crash is `Porsche.exe+4A59F`. Measured on Nordschleife: 1090 imported primitives with `FullAmbient`, all carrying the `Opaque` slots; an A/B package renaming only the RMth to `Opaque` (slots then valid) loaded and raced. Working `Opaque` exports such as Brands Hatch are unaffected because the fixed slots match their method.

## Goals / Non-Goals

Bind streams by the semantics of the chosen render method, verify the correspondence at export, keep `MASK` and the cutout template selection. Non-goals: changing the cutout template choice or render-state profile, converting `MASK` to `Opaque`, changing the `uI` device layout, the GLB import budgets, the render-method records themselves, or the loader.

## Decisions

- **Binding resolution is data-driven.** For each render method the exporter derives a kind-to-slot mapping (kinds: VT, NM, UV, DF) from the native primitives that already use the method in the same CRP, and requires every native example of one method to agree. The mapping is cross-checked against the method's key table as `RenderMethod::resolve` enumerates it: every bound slot must be in range. A method without a complete VT and UV binding, or with inconsistent evidence, has no binding and exports that bind it are rejected.
- **The kind a method cannot bind is omitted only when unused.** The DF and NM key values are learned from methods that bind them (for example the DF key is the value behind `Opaque` slot 9). When the target method's table does not contain a kind's key, the stream is omitted only after checking the material's built options (`RenderMethod::built_ops` over the material's flags and op mask) consume no op with that key; otherwise the export fails with a diagnostic naming the material, method and kind. This keeps `FullAmbient` cutouts (no DF) working while refusing genuinely incompatible pairs.
- **Generated road articles confirm the `Opaque` method.** Generated circuit tracks are stored road-only, so repacking them (route replacement, re-staging) must bind their road material without native scenery. A generated road article — identified by the generator's existing road predicate — may confirm the `Opaque` method only. The exception is a bounded circularity, reviewed in t02: the generator itself requires the `Opaque` template, the road descriptors it re-confirms were written from the template's native evidence at generation time, imported and private articles cannot ride it (they carry unique `I` tags), no other method can be confirmed, and all cross-checks (in range, VT and UV required, agreement) still apply. `opaque_articles_keep_the_previous_fixed_layout` pins the exact pre-fix `Opaque` bytes, so the exception can only reproduce slots the fixed layout already used.
- **Packing takes the binding, not constants.** `primitive_parts` and `primitive_bytes` receive the binding of each primitive's material and write that method's slots; descriptors are emitted only for bound kinds. Articles whose primitives use different materials resolve per primitive. The production callers supply the bindings: `append_assets` through the alpha-mode templates, `private_article_parts` through the reused source materials, `static_circuit` through the cloned surface materials.
- **Export verifies the staged bytes.** After staging, every new primitive's stream descriptors are checked against its material's render-method key table — the slot is within the table and matches the method's binding for the descriptor's kind. The existing round-trip check in `append_assets` extends to this verification, and the staged snapshot path rejects a package whose descriptors do not correspond, so the pre-fix output (fixed `Opaque` slots on a `FullAmbient` material) fails instead of shipping.
- **`Opaque` stays byte-identical.** An article bound to `Opaque` writes exactly the previous slots (DF=9, UV=10, VT=11, NM=8), so working packages round-trip unchanged.
- **Fixtures grow `RMth` records.** Test CRPs carry synthetic `RMth` level records with the documented layout (name, passes, ops, blocks) and native example articles, pinning `Opaque` (DF=9, UV=10, VT=11, NM=8) and `FullAmbient` (UV=8, VT=9, no DF) expectations from the measured tables.

## Risks / Trade-offs

- A template method without native examples in the CRP has no binding evidence; such exports are rejected (fail closed) instead of guessed. This matches the existing behavior when no compatible cutout material exists.
- Omitting DF for `FullAmbient` matches native cutout articles; per-vertex colors are not consumed by that method and are dropped for its primitives, as in shipped content.

## Open Questions

None.

## Acceptance evidence

On 2026-12-15 the driver accepted successful runs on the current Nord
Eifel package as manual gameplay evidence: the race loads and both
player and opponents drive. This is not a fresh run of the obsolete
asphalt fixture. Keep the specific MASK/FullAmbient failure covered by
the automated stream-binding and staged-descriptor regressions. The
strict Clippy check remains open.

## Automated verification

Formatting, strict Clippy with warnings denied, the locked test suite
and the locked release build passed on 2026-12-15. The test suite
includes the synthetic MASK/FullAmbient fixture, staged-descriptor
validation against pre-fix bindings, and Opaque layout compatibility.
