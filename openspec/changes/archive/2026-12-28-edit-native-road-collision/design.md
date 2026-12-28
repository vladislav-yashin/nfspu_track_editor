## Scope and invariants

- Address a world Road by stable article and primitive ordinal, not surface name, model-world offsets or a particular circuit.
- Decode only validated untransformed road ribbons. Leave visible draw lists, existing buffer offsets, material keys, winding and object tables untouched. Retarget only the selected primitive records and the owning article's streams. Expand bounds conservatively; do not shrink them.
- Use bounded normalized axes, absolute world-space Y, bilinear XZ and matching piecewise edge profiles. The cap of 96 indexed corners matches the bounded native correction workflow; it is not asserted to be a universal engine limit.
- Save compact absolute grid overrides, not a series of opaque file patches. Validate the entire pending set against the immutable source before publishing one history entry. Reapplying an identical edit is a no-op; returning a target to its original grid removes its override.
- A revision is a document edit counter, not a change to selection or a file-save counter. Preserve undo after saving, and track the last persisted native grid state independently from the immutable opening baseline.

## Separate persistence decisions

Editing never authorizes disk writes. Export/staging use separate outputs. MCP in-place saving deliberately names the installed track, with no arbitrary output path or unqualified "save". Both preview and confirm verify identity, containment and expected current bytes. The transaction writer verifies targets again on commit, records recoverable backups, publishes prepared replacements and only then advances the saved baselines. This is a rollback/recovery transaction, not a simultaneous multi-file switch for an already running game.

For collision-only changes, vertex colours and sampler modes of rendered draws are unmodified. Keep these capabilities only when a marker of the exact permitted type already authenticates the source bytes. Never infer them merely from a filename or the presence of a stale file. Check each marker separately and omit absent/invalid evidence from staged distributions; in-place saving leaves preexisting inert invalid markers alone and refuses unsafe or externally replaced markers. The independent game loader remains the authority on the resulting package.
