# Spec Delta

## ADDED Requirements

### Requirement: Update an authored circuit through MCP

`update_circuit` SHALL require `document_id`, `expected_revision` and a complete replacement route in game-space metres for the active generated circuit. It SHALL preserve identity and unrelated edits and return changed status, revision and slice count. It SHALL NOT publish files.

#### Scenario: Regenerate a route

- **WHEN** a valid route with compatible dependencies changes
- **THEN** the viewport and collision reflect the new road at one new revision and one Undo or Redo switches the complete state

#### Scenario: Keep identical data

- **WHEN** an equivalent unchanged route is submitted
- **THEN** the result indicates no change and preserves revision and history

#### Scenario: Protect existing work

- **WHEN** the document is stale or lacks a valid marker, route shapes are mixed, a bend folds, or dependent edits cannot be preserved
- **THEN** the tool reports the conflict or failing dependency and leaves the document, history and packages intact
