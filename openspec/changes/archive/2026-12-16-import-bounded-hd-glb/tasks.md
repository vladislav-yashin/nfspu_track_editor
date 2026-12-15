## 1. Implementation

- [x] 1.1 Share one bounded, mip-aware local import path between the editor and MCP, retaining inline limits.
- [x] 1.2 Preserve order, image identity, atomic undo and cancellation.

## 2. Verification

- [x] 2.1 Test limits, failed images, cancellation, placement and undo/redo. Run formatting, strict validation, clippy, locked tests and release build.
- [x] 2.2 Stage the original full-resolution file in one isolated MCP import. Compare geometry, image dimensions, mip bytes and gameplay with independent references.
- [x] 2.3 Acceptance: owner accepted the current Nord Eifel drive and existing import evidence instead of requiring a separate drive of the historical exact export.

Exact live fixture prepared on 2026-12-16: copied the original nord_hd_mcp export with every file hash verified into an isolated Enhanced installation. FSH SHA-256 740afbe9a25ba1a5ea02fcfd588cacd4aaf21de58674a8c1eac8bb45127c985d; CRP SHA-256 5b848610a216fd9c4addf9b8b72d1745e1dc331f3cb8cb6b11df561d3a6214af. The regular installation uses this same FSH but a different CRP and manifest, so its race is not evidence for the untouched export. Live drive pending.

Acceptance on 2026-12-16: the owner explicitly waived the separate historical-fixture drive. The current Nord Eifel drive confirmed clear textures and good performance. The already recorded one-call import and byte comparisons establish the exact historical fixture offline; its live result is not claimed as a pass.
