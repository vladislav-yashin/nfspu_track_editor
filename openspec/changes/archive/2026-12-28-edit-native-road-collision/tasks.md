## 1. Implementation

- [x] 1.1 Add bounded inspection, grid planning and conservative native CRP serialization.
- [x] 1.2 Integrate revision checks, atomic preview/apply, history and staging; preserve eligible accelerator markers.
- [x] 1.3 Add an explicitly named in-place MCP save for the open installed track, preview, external-edit safeguards and journaled marker/CRP writes.
- [x] 1.4 Document coordinates, topology, save destinations and refusal cases.

## 2. Verification

- [x] 2.1 Exercise invalid requests, seam continuity, undo/redo, actual MCP transport, package marker validity and round-trip geometry.
- [x] 2.2 Verify an independently parsed real package after a complete MCP edit and save on an isolated copy.
- [x] 2.3 Validate OpenSpec, formatting, Clippy, Rust tests and the release build.
