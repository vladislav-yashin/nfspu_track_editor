## ADDED Requirements

### Requirement: Preserve digest-bound renderer markers after native collision edits
Staging, enhanced package export and explicit in-place saving SHALL bind each previously valid renderer marker to the exact exported CRP when the change preserves its rendering semantics. An absent, malformed or stale source marker SHALL NOT be upgraded implicitly.

#### Scenario: Collision refinement changes only invisible geometry
- **WHEN** a track with correctly bound diffuse and sampler markers is staged after a native collision edit
- **THEN** both new markers refer to the digest of the staged CRP and the source package is untouched.

## MODIFIED Requirements

### Requirement: Opt into CRP texture addressing

Enhanced exports SHALL provide an unchecked desktop option and an optional MCP Boolean `preserve_texture_addressing`. An explicit true SHALL add an 85-byte ASCII file named by appending `.samplers` to the exact schema 1 geometry filename in the package directory or ZIP, and state the loader requirement. Its contents SHALL be `NFS5-CRP-SAMPLERS-1 `, the lower-case hexadecimal SHA-256 of the final packaged CRP, and a single LF. The option SHALL NOT alter the manifest or the resource bytes.

#### Scenario: An author opts in

- **WHEN** a generated or installed track is exported with texture addressing enabled
- **THEN** the marker sits beside the geometry under its declared filename plus `.samplers`
- **AND** the digest matches the exact shipped geometry, including any pending edits

#### Scenario: Legacy export

- **WHEN** the option is omitted or false and no valid source marker can be preserved
- **THEN** no sampler marker or extra loader requirement is emitted, even if an invalid sidecar exists in the source

#### Scenario: Invalid request

- **WHEN** an MCP caller supplies a non-Boolean option
- **THEN** no archive is published

#### Scenario: Preserve an eligible installed marker

- **WHEN** the option is omitted or false and an existing valid sampler marker can be preserved without changing its rendering semantics
- **THEN** the exported sampler marker is bound to the exact shipped geometry.
