# Design

## Context

`src/collision_edges.rs` uses a source vector and sparse edits. The existing gameplay specification expressly rejects additions and removals, so its prohibition must be scoped to replacement.

## Goals / Non-Goals

Append or remove validated records atomically while retaining replacement semantics and staged byte fidelity. Installation writes and changes to existing MCP request shapes are out of scope.

## Decisions

Keep an ordered sequence of references to original record bytes plus owned additions. Record topology and selection together in shared history. Preserve the opaque four-byte header and each surviving 28-byte record except explicit field edits. Initialize new material tags with zero high bytes. Reparse and compare before staging.

Expose dense IDs valid at one revision. Resolve deletions against the original request snapshot, then compact and remap selection, overlays, probe lookup and replacement IDs. Require a fresh list after compaction. Treat manual edits as authoritative when staging. Circuit regeneration must reject unresolved topology overrides.

## Risks / Trade-offs

The header is undocumented and is not a count. Require an existing EDG and reject deletion of its last usable edge. Keep package barrier checks active even when the edit itself is valid.
