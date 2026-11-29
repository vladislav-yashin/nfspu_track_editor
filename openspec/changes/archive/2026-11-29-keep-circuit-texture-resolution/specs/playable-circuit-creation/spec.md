# Spec Delta

## ADDED Requirements

### Requirement: Preserve circuit texture resolution during staging

Staging a generated circuit SHALL serialize the same FSH entries, dimensions, and pixels as in-place saving for the same document state. It SHALL NOT resample or reduce texture dimensions as part of staging.

#### Scenario: Stage and save agree on a large texture

- **WHEN** the active document contains a 1024×1024 texture and the user stages the generated circuit and saves the same state in place
- **THEN** both FSH files contain that entry at 1024×1024 with the same pixels
- **AND** staging changes no texture dimensions relative to the active document

#### Scenario: Keep an originally small texture unchanged

- **WHEN** a generated circuit uses a 128×128 texture and no replacement is pending
- **THEN** the staged FSH keeps the original entry at 128×128 and preserves its mip chain

#### Scenario: Textures exceed the budget

- **WHEN** the retained textures exceed the decoded-texture budget or an FSH block-size limit
- **THEN** staging reports the resource and the limit and publishes nothing

### Requirement: Warn about large textures without blocking publication

When a staged circuit retains a texture above 256 pixels on either side, the editor SHALL report a warning that the original PC v3.5 renderer may reject it. The warning SHALL NOT prevent publication.

#### Scenario: Publish a full-resolution circuit

- **WHEN** staging retains a 1024×1024 texture and all hard resource limits pass
- **THEN** validation reports the large-texture warning and the package remains publishable
- **AND** the staged FSH keeps the 1024×1024 entry
