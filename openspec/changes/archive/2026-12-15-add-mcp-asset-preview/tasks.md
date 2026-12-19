# Tasks

## 1. Preview models and textures through MCP

- [x] 1.1 After `add-mcp-viewport-screenshot`, add target validation and snapshot lookup for library models and effective texture pixels. Test mismatched kinds and stale IDs.
- [x] 1.2 After 1.1, implement isolated model framing and alpha-preserving texture sizing. Reuse bounded delivery and document both request variants. Check framing, alpha and GL state restoration against fixtures.
- [x] 1.3 After 1.2, test one HTTP image block per response, replacement and Undo, unknown tags, invalid combinations, repeated document IDs versus fresh revisions, timeouts and unchanged UI state.
- [x] 1.4 After 1.3, manually compare a textured imported tag and an existing library tag with the creation dialog and confirm the main viewport stays unchanged.

## 2. Regression

- [x] 2.1 After group 1, verify `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-asset-preview --strict` all pass.

Automated verification on 2026-12-15: 551 tests passed, 17 opt-in tests skipped; the locked release build and strict change validation passed on the same editor source. This does not satisfy manual tasks.

Manual Windows verification on 2026-12-15: compared stock Coastal CONE and a textured four-vertex GLB imported as I000 against the Add object dialog. Both previews matched in shape and texture. The 600-pixel viewport PNGs before and after the MCP preview were byte-identical with no revision change. Test edits were undone without saving.

## Live verification (2026-12-19)

The SGN3 sign and textured I000 import matched the rotating creation previews. For each request, viewport PNG hashes before and after the preview were identical.
