# Tasks

## 1. Diagnostic model and package entry point

- [x] 1.1 Add the validation report and diagnostic types with severity, code, message, location, resource, object, record ID, edge ID, sample index, and suggestion; verify serialization and sorting tests.
- [x] 1.2 Deduplicate repeated findings by code/resource/location and keep a count; verify a test with many findings for one hole returns one summarized diagnostic.
- [x] 1.3 Add a package-level validation entry point that accepts a prepared package, route/gameplay data, and optional registration targets; verify a valid fixture returns `publishable: true` with no errors.
- [x] 1.4 Document the report fields and the difference between errors and warnings in `README.md`; verify the documented sample matches the serialized output.

## 2. Route and collision continuity

- [x] 2.1 Sample the route at the validation interval and report drivable-coverage gaps and height differences; verify synthetic hole and height-jump fixtures produce the expected coordinate and sample index.
- [x] 2.2 Report excessive grade changes, folded sections, width violations, and missing barrier coverage; verify a synthetic fold and a missing barrier each produce an error.
- [x] 2.3 Cap and summarize repeated continuity findings; verify a long invalid route does not produce an unbounded report.

## 3. Start grid and racing lines

- [x] 3.1 Compute grid slots for the requested racer count using the same slice and side rule as generation; verify pole, alternating side, and last-slot positions against a fixture.
- [x] 3.2 Report an off-road slot, barrier crossing, overlap, or start-scene mismatch; verify each condition with a focused test.
- [x] 3.3 Validate both racing lines for presence, point count, closed loop, road containment, barrier clearance, and abrupt changes; verify a missing file, an open line, and an out-of-corridor point.

## 4. Visual road coverage

- [x] 4.1 Gather placed visual assets and raycast at route samples when an imported visual road is present; verify a covered sample passes and a missing triangle produces an error with the nearest asset name.
- [x] 4.2 Report visual height offsets with both measured heights and classify possible overhang or bridge cases as warnings; verify a synthetic offset test.
- [x] 4.3 Document the static nature of visual validation and its tolerances in `README.md`; verify the documented limitations match the test fixtures.

## 5. Registration and records

- [x] 5.1 Add non-mutating checks for track file ID, catalogue ID, display name, title/selector IDs, and primary and Enhanced locale entries; verify duplicate-name and missing-locale tests.
- [x] 5.2 Compare saved records with the installation catalogue and report count, ID, order, or format differences with the first differing record index; verify an old-profile fixture remains byte-identical.
- [x] 5.3 Add resource-limit checks for CRP, FSH, EDG, SCN, and texture budgets; verify each limit with a focused fixture.

## 6. Publish gate and MCP

- [x] 6.1 Run validation in the generator and staging flow before publication and keep the scratch package when errors remain; verify an invalid package publishes nothing and a valid package publishes unchanged resources.
- [x] 6.2 Add MCP package-validation and registration-preflight tools with structured diagnostics; verify an error response includes every diagnostic and no source file changes.
- [x] 6.3 Document the validation tools, error codes, and publish gate in `README.md`; verify the documented commands and placeholders are accurate.

## 7. Integration and verification

- [x] 7.1 Build one valid package and one package with a hole, an off-road grid slot, a bad line, a duplicate name, and an old profile; verify the report identifies each problem with the expected ID or coordinate.
- [x] 7.2 Run `cargo test --locked` and verify all validation, publish-gate, and MCP tests pass.
- [x] 7.3 Run `cargo build --release --locked` and verify the release binary builds.
- [x] 7.4 Verify no validation path launches OpenUnleashed or modifies the source installation.

## Workflow follow-up

- Run `openspec validate validate-track-package --strict` before closing the change.
- Archive the change after implementation and verification are complete.
