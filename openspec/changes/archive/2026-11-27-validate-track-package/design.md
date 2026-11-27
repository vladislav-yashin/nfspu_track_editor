# Design

## Context

See `proposal.md` for motivation. The generator already validates route spacing, grades, ribbon folds, overlaps, and per-slice drivable coverage. Registration already checks file ID and catalogue uniqueness and appends a new record. Most failures are returned as the first `anyhow` error string, so an agent gets a slice number or a generic records message rather than a structured finding. Staging builds a scratch package and publishes it atomically.

## Goals / Non-Goals

**Goals:**

- Run one validation pass over a prepared scratch package and collect all findings.
- Provide stable diagnostic codes, severity, coordinates, resource names, object/mesh names, and record/edge IDs.
- Block publication on errors while allowing warnings.
- Check route/collision continuity, start grid, both racing lines, visual road coverage, registration identity, old-profile records, and resource limits.
- Keep validation read-only with respect to the source installation.

**Non-Goals:**

- Running OpenUnleashed or any other engine process.
- Proving that an AI car completes a lap in either direction.
- Repairing the package automatically; the report tells the agent what to change.
- Migrating or rewriting old profiles.
- Replacing the generator's existing fast checks during generation; the package validator is the final preflight.

## Decisions

### One validation module with a package-level entry point

Create a validation module that accepts the prepared package root, the route/gameplay model, the active document when available, and the registration targets. It returns a `ValidationReport { diagnostics, publishable }`. Generator and staging call the same entry point before publication. Rationale: UI and MCP must not diverge, and a single report shape is easy for an agent to consume.

Alternative considered: extend each existing `ensure!` call. That preserves first-error behavior and cannot produce a complete report.

### Diagnostic model

Use a serializable diagnostic:

```text
severity: error | warning
code: stable snake_case identifier
message: human-readable summary
location: optional [x, y, z]
resource: optional game-relative path
object: optional mesh/article/asset name
record_id: optional EDG or catalogue record ID
edge_id: optional EDG ID
sample_index: optional route sample index
suggestion: optional correction
```

Sort by severity, resource, location, and ID. Deduplicate repeated findings for the same resource and location so a large hole does not produce thousands of identical errors.

### Dense route and collision sampling

Reuse the generator's slices but sample at a finer distance (target 0.5-1 m, bounded by a maximum sample count). For each sample, query the collision grid for a drivable patch and compare its plane height with the route height. Report the first few gaps and a summarized count for the rest. Barrier checks compare required side coverage with the current EDG records.

Rationale: the existing 6 m slice check can miss a short hole or a sharp height step between slices.

### Start-grid validation

Compute the grid from the same slice table and start rule used by the generated package: three slices per car, alternating sides, pole first. For each requested slot, check drivable coverage, barrier containment, and overlap with earlier slots. Resolve the start scene trigger to a slice and compare it with the intended start. This is deterministic and does not need the game.

### Racing-line validation

Check both direction files exist, parse to the expected point count, form a closed loop, stay within the road corridor, avoid barriers, and avoid abrupt height or direction changes. Use the same tolerance as the collision sampling and report the offending point index.

### Visual coverage validation

When `use_imported_road` is set, gather the placed visual assets and raycast downward at each route sample. A sample passes when a triangle exists within the expected vertical band and the height difference is within tolerance. Report the nearest asset name and both heights. This is a static check and may produce warnings near intentional overhangs or bridges; classify those as warnings unless the sample is far from any visual triangle.

### Registration and records preflight

Reuse `parse_track_table` and `LocTable` to read, not write, the catalogue, locale tables, and saved records. Check file ID, catalogue ID, display name (case-insensitive), title/selector IDs, and locale entries. Compare saved-record count, IDs, and order with the catalogue; report the first difference and the total count. Do not attempt to repair or truncate old profiles. This gives the agent a concrete record index and ID.

### Publish gate

`circuit::generate` and `Document::stage_track_for` keep their scratch-directory flow. After preparing all resources, run the validator. If `publishable` is false, return the report and leave the scratch directory available for correction; do not call the snapshot publisher. If true, publish and include the report summary in the result.

## Risks / Trade-offs

- **False positives from visual coverage** → classify suspicious overhang/bridge cases as warnings, use a vertical tolerance, and let the author inspect the asset name.
- **Old-profile variants** → report incompatibility rather than guessing a migration; add explicit fixtures for known profile shapes.
- **Performance on long tracks** → cap the sample count and summarize repeated findings; the validator runs once before publish, not on every edit.
- **Duplicate diagnostics** → deduplicate by code/resource/location and keep a count.
- **Start-grid math drift** → share the slice/grid calculation with the generator and test against the pinned Open-Unleashed grid examples.
- **Validation becomes a second source of truth** → keep generation checks fast and local; the package validator is the final gate and reports the same conditions with structured detail.

## Migration Plan

No on-disk migration. Existing packages can be revalidated and republished. A package that previously published with an error now stays in its scratch directory with diagnostics; the source installation and earlier snapshots remain unchanged. MCP clients receive the report in the existing structured error envelope plus a `diagnostics` array.
