# Tasks

## 1. Texture catalog and document edits

- [x] 1.1 Preserve the FSH path and map the texture entries used by rendered CRP and SCN meshes. Verify that both object types resolve to the same entry when they share an image and that duplicate names and unresolved references are excluded.
- [x] 1.2 Decode and validate PNG input, build mip levels, and commit replacements through document history. Verify invalid, oversized, and equivalent input, alpha, multiple replacements, and Undo and Redo alongside scene edits.

## 2. Editor and MCP

- [x] 2.1 Add the texture list and PNG picker to the object inspector and update the affected GPU images. Verify shared replacement and restored texture appearance in the wide and compact workspaces.
- [x] 2.2 Add and document the two MCP tools. Verify through Streamable HTTP that discovery, a valid replacement, a no-op, an invalid request, and a stale revision produce the specified outcomes.

## 3. Staged FSH export

- [x] 3.1 Implement FSH serialization. Verify pixel and mip round trips, alpha, entry names and order, copied payloads, and shared offsets in a synthetic archive.
- [x] 3.2 Add and document staged texture export and track-switch handling. Verify export, Undo and re-export, rejection of installation destinations, preservation of previous snapshots, and retry after failure.

## 4. Integration verification

- [x] 4.1 On an isolated track copy, apply a shared texture replacement in the editor and via MCP, inspect affected and unaffected surfaces in the viewport, then verify the staged FSH in OpenUnleashed. Compare source resource hashes before and after.
- [x] 4.2 Run `cargo test --locked` and `openspec validate replace-shared-track-textures --strict`.
