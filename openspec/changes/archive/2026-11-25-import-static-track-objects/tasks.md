# Tasks

## 1. OpenUnleashed compatibility

- [x] 1.1 On isolated Alps data, append a single-LOD library article with asymmetric triangle geometry and an existing opaque material. Verify the new tag resolves to that mesh at two GEOM placements using the pinned loader and matched replay frames. Check that original article and material indices are preserved.
- [x] 1.2 Add a new CRP material and an FSH entry with a four-color image. Verify texture name resolution, channel and UV orientation, and mip decoding in the staged data. Compare the candidate frames with the baseline.
- [x] 1.3 Verify the proposed collision exclusion against a control that collides, with the original animation definitions intact. Run a separate alpha cutout experiment and record the confirmed limits in the change before proceeding with the importer.

## 2. Shared import and staging

- [x] 2.1 Decode bounded self-contained GLB files into the verified static profile. Cover material groups, coordinate conversion, mirrored nodes, primitive partitioning, malformed data, external references, unsupported required features, omitted channels, and input limits with focused tests.
- [x] 2.2 Add material conversion, explicit existing-texture bindings, and new FSH entries. Verify unique name allocation, opaque color and PNG/JPEG handling, mip levels, preservation of FSH aliases, and diagnostics for invalid bindings.
- [x] 2.3 Add document import state and a single revision-checked history operation. Verify inspection is read-only, stale and invalid commits preserve state, the asset can be placed again, and Undo/Redo restores the same IDs and textures independently of the source file.
- [x] 2.4 Extend the resource writers and stage the complete CRP, FSH, and forward SCN snapshot. Verify reopening, preservation of existing resource data, snapshot consistency after Undo, failure without partial publication, and isolation of import-dependent edits from in-place save and standalone texture export.

## 3. Objects workspace and MCP

- [x] 3.1 Add the Objects import dialog and refresh the library, viewport, picking geometry, and texture inspector after document changes. Verify preview, texture selection, import, subsequent placement, cancellation, and Undo/Redo in the normal editor workflow. Document the supported profile and staging action.
- [x] 3.2 Add `inspect_object_import` and `import_object` with bounded input, typed diagnostics, and the shared import operation. Verify endpoint behavior for inspection, a valid commit, a stale or repeated request, and invalid input. Document the request and result fields.

## 4. Integration verification

- [x] 4.1 Import equivalent fixtures through UI and MCP and stage each result. Reopen the staged data and verify both use the same asset, material, placement, and history behavior. Verify an exported candidate in OpenUnleashed using isolated game data and a matched replay.
- [x] 4.2 Run `cargo test --locked`, `cargo build --release --locked`, and `openspec validate import-static-track-objects --strict`. Verify that original game data is unchanged and local verification artifacts are excluded from Git.
