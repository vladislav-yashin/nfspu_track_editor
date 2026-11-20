# Design

## Context

Open-Unleashed has a Rust track asset loader and a standalone 3D viewer. Its scene parser identifies camera records and reads their positions alongside other scene data. The export needs source spans because a model built for playback does not guarantee that serializing it reproduces the original text.

## Goals / Non-Goals

Establish a single authority for an open document, with deterministic scene export and an observable change history. The first release supports one active document per editor instance. Multi-user synchronization and general binary format writers are outside this design.

## Decisions

### Desktop track import

Start with a Windows desktop editor and a Rust core. Evaluate the Open-Unleashed loader and viewer as the first integration route because they already resolve the track bundle and render the geometry. They are GPL-3.0-or-later. Record the dependency and distribution decision before incorporating upstream code. The loader boundary also supports an independently implemented import adapter if direct reuse is unsuitable.

The user selects the installation at runtime. Keep machine-local settings outside version control. Use the existing game-relative layout when looking up source assets and keep installed assets out of the repository.

### One command path for the viewport and MCP

Keep the document, selection, revision, and history under one editor service. Route MCP requests to that service and serialize validation and mutation with UI commands. Use an opaque ID per opened document and stable camera IDs within that document. Advance the revision on every committed change, including undo and redo. Commit each successful move as one history entry. Treat an equal position as a no-op. The viewport and inspector observe committed state from the same service.

### Attach MCP to the active editor

Host a user-enabled Streamable HTTP endpoint in the editor process. This allows a separately launched client to attach to the current window. A client-spawned stdio process would need a separate bridge to reach the active document. Bind to loopback, validate Host and Origin, and issue a per-session credential. The tool surface consists of `get_editor_context` and `move_camera`. Export stays a UI action. Verify discovery and tool calls with one external MCP client during implementation.

### Preserve the imported scene bytes

Retain the original scene bytes and map each editable camera position to its numeric token spans. Build the staged file from the immutable source and the current document state on every export. Use game-space coordinates at the document and MCP boundary. Convert between game and viewport coordinates at the rendering boundary. Format edited values with locale-independent numbers and reparse the candidate before publishing it. Write to a temporary file in the staging destination and publish the validated result atomically.

## Risks / Trade-offs

- A rendered camera marker establishes its position in the editor. Confirm the exported change in OpenUnleashed using the same Alps replay, trackside camera mode, and render point for the baseline and candidate scenes. Repeat the baseline render after restoring the scene to check that the comparison is reproducible.
- Track variants or resource lookup may affect loading. Map the Alps file set and document support for the tested installation before expanding track coverage.
- Some track data is reverse-engineered. Keep source provenance and use original resource hashes for local verification. Use synthetic camera scenes for automated tests that run without the game.

## Migration Plan

This is the initial editor release. For replay verification, point OpenUnleashed at a separate copy of the game resources with `NFS5_GAME_PATH` and set `NFS5_SAVE_DIR` to a temporary directory. Record the baseline scene hash before placing the staged replacement. Restore the baseline scene after testing and verify its hash.

## References

- [Open-Unleashed track loader](https://github.com/Second-Boot/Open-Unleashed/blob/main/crates/nfs-assets/src/track.rs)
- [Open-Unleashed track viewer](https://github.com/Second-Boot/Open-Unleashed/tree/main/tools/track-viewer)
- [Open-Unleashed scene parser](https://github.com/Second-Boot/Open-Unleashed/blob/main/crates/nfs-formats/src/scn.rs)
- [Open-Unleashed license](https://github.com/Second-Boot/Open-Unleashed/blob/main/LICENSE)
