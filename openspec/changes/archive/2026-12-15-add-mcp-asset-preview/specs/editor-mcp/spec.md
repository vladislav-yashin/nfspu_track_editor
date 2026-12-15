## ADDED Requirements

### Requirement: Preview models and textures through MCP

`get_asset_preview` SHALL take `document_id`, `expected_revision`, optional `max_dimension` (1–2048) and either `kind=model` with `asset_tag` or `kind=texture` with `texture_name`. It SHALL return a single inline PNG with the resolved target, document ID, revision and pixel dimensions without altering the viewport, selection, document, history or disk.

#### Scenario: Frame a library model

- **WHEN** a client requests a drawable library tag
- **THEN** the complete model appears in isolation at a repeatable angle with current materials and no other placements

#### Scenario: Inspect replacement pixels

- **WHEN** a client requests a named texture after replacement and again at the revision after Undo
- **THEN** the first image reflects the replacement and the second the restored pixels, with alpha preserved and original source dimensions reported for each effective image

#### Scenario: Reject unusable targets

- **WHEN** the context is stale, target ambiguous or missing, mesh undrawable, size invalid or required rendering unavailable
- **THEN** a structured error identifies the cause without returning a placeholder or prior preview
