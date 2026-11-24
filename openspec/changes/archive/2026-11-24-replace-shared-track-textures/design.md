# Design

## Context

`Track::load` resolves CRP materials to decoded FSH images. The OpenGL viewport groups mesh draws by the resolved image and material settings. `Document` owns history and revisions for both the inspector and the MCP server.

## Goals / Non-Goals

The edit targets one entry in the active track's main FSH. Both CRP articles and SCN placements expose that entry when their rendered geometry uses it. The track FSH remains portable as a game resource with the same path and directory names. The scope is limited to resolved, unambiguous entries in that archive.

## Decisions

### Address the source image

Retain the FSH relative path and entry identities at import. Use the same material-to-image mapping for rendering, the inspector, and MCP discovery. Derive the texture list for a CRP article from its rendered mesh parts and for an SCN placement from its resolved library mesh. Deduplicate by entry identity and expose the exact FSH name as the MCP key for uniquely named entries. A shared entry keeps the existing material and mesh references valid.

### Share validation and history

Use one PNG-to-RGBA validation path for the native file picker and the MCP request. Require the original width and height so texture coordinates and the mip layout retain their meaning. Limit the encoded PNG to 1 MiB before decoding and bound decoder allocation by the expected image size. Store immutable image data and mip levels in the document so Undo, Redo, and export need only the current document. Compare decoded base pixels to treat equivalent uploads as a no-op. Use the existing history and revision checks and recheck the MCP target under the document lock before committing.

Expose `list_object_textures` with `document_id` and `object_id`, and `replace_track_texture` with `document_id`, `expected_revision`, `texture_name`, and `png_base64`. The latter carries the PNG bytes within the bounded request. The existing authorized endpoint and structured conflict errors apply.

### Refresh shared GPU images

Keep mesh batches and picking data. Refresh the affected image resources on the UI thread and derive the effective cutout mode from the new image alpha and the original material blend setting. Request repaint on an MCP edit. Use the same refresh path after Undo and Redo.

### Publish a validated FSH snapshot

Rebuild the SHPI directory from the loaded source. Preserve entry names, order, directory ID, unaffected payloads, and alias relationships between those payloads. Emit replacement entries as ARGB8888 and regenerate their original mip count, preserving placement metadata and compatible attachments. Reparse the completed archive, compare replacement pixels and mip levels, and check that untouched entries are preserved before publishing. The existing FSH loader accepts unpacked SHPI.

Use the native directory picker for the staging parent. Resolve it before writing and reject the source installation and its descendants. Write a new snapshot under the parent with the original relative FSH path. Publish the complete snapshot after validation and report its path. Track the latest successful export state independently of the scene save state and include pending texture changes in the track-switch confirmation.

## Risks / Trade-offs

- SHPI archives can have shared offsets, compressed payloads, and attachment chains. Verify reconstruction against synthetic cases and an isolated installed-track copy before accepting the export.
- Preview and export share the generated mip data. Verify mip order, alpha, and cutout rendering both in the editor and after loading the staged FSH in OpenUnleashed.
- Existing source installs and older staged snapshots are the inputs for testing and rollback. Each new snapshot has its own destination.
