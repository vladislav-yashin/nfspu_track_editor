## 1. Implementation

- [x] 1.1 Share one bounded, mip-aware local import path between the editor and MCP, retaining inline limits.
- [x] 1.2 Preserve order, image identity, atomic undo and cancellation.

## 2. Verification

- [x] 2.1 Test limits, failed images, cancellation, placement and undo/redo. Run formatting, strict validation, clippy, locked tests and release build.
- [x] 2.2 Stage the original full-resolution file in one isolated MCP import. Compare geometry, image dimensions, mip bytes and gameplay with independent references.
- [x] 2.3 Verify this exact export in a live drive separately from the manually split control.

The user confirmed that the in-game checks passed.
