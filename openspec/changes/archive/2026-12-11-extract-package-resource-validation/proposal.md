# Proposal

## Why

Package file checks share `validation.rs` with route, collision, start grid, visual coverage, and registration checks. A private resource module gives the package layouts and file-format checks a single place to evolve.

## What Changes

- Move the expected resource sets and CRP, FSH, EDG, and SCN checks into `validation::resources`, together with the tests that call individual format checks.
- Preserve the native and Enhanced validation profiles, diagnostic contents and order, and publication decisions.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

None. The existing `track-package-validation` and `enhanced-track-package-export` requirements apply as written.

## Impact

The extraction is confined to `src/validation.rs` and a new `src/validation/resources.rs`.
