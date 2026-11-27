# Tasks

## 1. Path inspection and preview metadata

- [x] 1.1 Add a bounded local-path GLB reader and report its configured byte limit; verify unit tests cover a missing file, an oversized file, and a valid GLB.
- [x] 1.2 Extend the inspection result with source coordinate conversion, baked-transform state, scene bounds, vertex count, triangle count, part count, and alpha modes; verify a fixture asserts every field.
- [x] 1.3 Add the MCP path inspection operation with document/revision checks and a structured error for an unusable path; verify the MCP integration test reads the same fields as the editor preview.
- [x] 1.4 Document the path tool, preview fields, memory limit, and visual-only boundary in `README.md`; verify the documented example uses a placeholder path and matches the tool schema.

## 2. Automatic split and shared textures

- [x] 2.1 Partition model parts into groups that satisfy the vertex, corner, part, material, and texture budgets, preferring node then spatial grouping; verify unit tests cover a node-sized model, an oversized single node, and a model that already fits.
- [x] 2.2 Add a shared image-to-FSH assignment for one import operation and reuse it in every group; verify a test with one image used by several groups allocates exactly one FSH entry.
- [x] 2.3 Add a grouped import edit that creates every asset and placement with the same source transform and one Undo step; verify import, Undo, and Redo restore all tags and placement IDs.
- [x] 2.4 Add group movement and rotation through the shared history; verify moving one member updates the group offset without changing relative placement.
- [x] 2.5 Add the MCP path import operation with optional split configuration; verify an integration test imports a split fixture, lists every placement, stages it, and reopens the staged track.
- [x] 2.6 Document split grouping, the object-list behavior, and the current serialization limitation in `README.md`; verify the documented behavior matches the staged result.

## 3. Alpha-mask materials

- [x] 3.1 Preserve PNG/JPEG alpha for non-opaque materials and retain the material alpha mode; verify a cutout fixture keeps its transparent pixels and a blend fixture is reported as unsupported.
- [x] 3.2 Select a compatible cutout material template from the active track and write the texture and addressing; verify a staged cutout asset renders with the expected material flags and texture entry.
- [x] 3.3 Document supported and unsupported alpha modes in `README.md`; verify the documented rejection message appears in the MCP error test.

## 4. Integration and verification

- [x] 4.1 Add a large-model fixture comparable to a multi-section track and verify it requires more than one group, imports in one call, and preserves bounds, UVs, materials, and textures.
- [x] 4.2 Run `cargo test --locked` and verify all path, split, alpha, undo, and staging tests pass.
- [x] 4.3 Run `cargo build --release --locked` and verify the release binary builds.
- [x] 4.4 Verify the imported visual model does not change a circuit's generated road collision, barriers, start data, or racing lines.

## Workflow follow-up

- Run `openspec validate import-large-glb-models --strict` before closing the change.
- Archive the change after implementation and verification are complete.
