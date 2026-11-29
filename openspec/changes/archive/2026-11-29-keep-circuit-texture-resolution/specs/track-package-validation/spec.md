# Spec Delta

## ADDED Requirements

### Requirement: Warn about textures above the original renderer's size profile

The validator SHALL report a warning when a prepared FSH entry is larger than 256 pixels on either side. The warning SHALL identify the entry, its dimensions, and the original renderer's comfort limit, and SHALL NOT block publication while the hard dimension, budget, and block-size limits pass.

#### Scenario: Report a full-resolution texture

- **WHEN** a prepared package contains a 1024×1024 FSH entry
- **THEN** validation returns a warning naming the texture and its 1024×1024 dimensions
- **AND** the package remains publishable when no error diagnostic remains

#### Scenario: Keep hard resource limits as errors

- **WHEN** an FSH entry exceeds the supported maximum dimension, exceeds a block-size limit, or the decoded texture total exceeds the budget
- **THEN** validation reports an error for that limit and publication is blocked

#### Scenario: Accept a texture within the comfort profile

- **WHEN** every FSH entry is at most 256 pixels on both sides and the hard limits pass
- **THEN** validation reports no large-texture warning
