# Design

## Context

`src/circuit.rs` stages both racing lines while generating a circuit:
`GameData/Track/racer/work/<id><0|1>.lsp`, a `u32` version field of `1` followed by one
`{f32 x, f32 z}` pair per route slice, written by `circuit::line_path`. `src/document.rs` rebuilds
the same two files from the prepared gameplay lines when the document has a route, and copies them
from the source installation otherwise. The staged snapshot therefore already holds both files when
the export runs, and `src/validation.rs` checks them only in the staging scopes
(`ResourceScope::Circuit`), never in the distributable scope.

`src/enhanced_export.rs` writes the archive: `README.txt`, `manifest.json`, then one ZIP entry per
declared resource read from `GameData/Track/`. The manifest mirrors the loader's
`docs/package-contract.md`.

## Goals / Non-Goals

**Goals:** ship both racing lines in the package directory, declare them in the manifest with the
loader's naming limits, and withhold a ZIP when either file is missing.

**Non-Goals:** regenerating line geometry in the exporter, changing the staged file set, changing
the `.lsp` binary format, or editing the loader's contract.

## Decisions

### Copy the staged files, do not regenerate them

`circuit::line_path` is the only definition of the staging location, and the gameplay code is the
only generator of line points. The exporter reads `staged.join(circuit::line_path(id, backwards))`
and stores the bytes as `<id><0|1>.lsp` in the package directory. A generator call in the exporter
would be a second source of the same geometry and could drift from the staged snapshot the
validation report describes.

### Manifest keys appended after `start_backward`

`Resources` in `src/enhanced_export.rs` mirrors the loader's field order, so the two new keys go
last rather than beside the optional `cameras` key, which the loader declares before the start
scenes. Both keys are always emitted: a package either ships both directions or is incomplete.

Names are validated by the existing `validate_resource_reference` with the `lsp` extension, which
already enforces the loader's plain-file-name rules, the reserved-device-name list and the
96-character limit.

### The distributable preflight requires both lines

`ResourceScope::Distributable` gains the same presence check the staging scopes use: for each
direction, a `line_missing` error naming `GameData/Track/racer/work/<id><0|1>.lsp` when the staged
file is absent. Route-relative line geometry checks (`check_lines`) stay out of this scope, so a
package whose lines were authored elsewhere does not block distribution. The copy loop in
`export()` keeps its own guard, so the ZIP stays unwritten even when an export is attempted without
the validation gate.

### Contract dependency

The loader's manifest parser rejects unknown fields, and its published resource set has no
racing-line roles. A package from this change therefore needs a loader build that adds the two
roles. Until that lands, the loader reports `manifest_invalid_json` for these packages. The editor
keeps schema `1` and does not bump the version, because the version number of a revised contract is
the loader's decision.

## Risks / Trade-offs

- Packages exported by this change are rejected by every loader build that ships schema 1 as
  published today. Export is still gated on the editor's own validation, so the mismatch surfaces as
  a loader finding, not as a silent in-game fallback.
- The lines are copied verbatim; a staged line that disagrees with the packaged geometry passes the
  export gate, exactly as route-relative findings already do.
- Both files are required, so a circuit authored without a route can no longer be exported. Staging
  such a package already fails when the source installation has no line files, so this widens no
  real case.
