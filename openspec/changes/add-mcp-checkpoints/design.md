# Design

## Context

Gameplay preparation, start scenes, package validation and staging would need a verified gate representation.

## Goals / Non-Goals

Allow generated circuits to replace ordered checkpoint gates only after in-game evidence confirms runtime support. Installation writes and changes to existing MCP request shapes are out of scope.

## Decisions

**Implementation blocked pending user confirmation in game.** The editor writes directional start triggers. The pinned OpenUnleashed `nfs-game` skill module reads skill-test checkpoints. Neither establishes that normal circuit races consume an ordered gate list. Before writing any code, require user evidence from isolated resources for original PC v3.5 with Enhanced and OpenUnleashed. Compare two isolated layouts across both directions. Record a valid lap, a missed gate and a wrong-order crossing, showing that the altered gate order controls progression independently of the finish trigger. Record builds, resource hashes, exact fields, units, limits and observed outcomes. If evidence is absent or negative, stop here and leave implementation open. Do not register a stub or count rejection as delivery.

After confirmation use a complete directional list of unique gate IDs, route slice indices and left/right XYZ endpoints in traversal order in game-space metres. Preserve the opposite direction. Keep authored data with the generated route and write only the verified runtime resource through staging. Reparse and compare it with the requested layout. Validate on start and geometry changes. Integrate after circuit update when scheduled together.

## Risks / Trade-offs

An editor-only sidecar may round-trip while the game ignores it. Require evidence for each claimed mode and reject unverified targets. Keep the finish trigger independent and preserve ordinary lap counting.
