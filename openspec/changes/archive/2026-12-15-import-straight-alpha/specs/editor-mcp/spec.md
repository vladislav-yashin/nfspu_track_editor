## ADDED Requirements

### Requirement: Report transparent material conversion

The editor SHALL include BLEND in the material descriptions and split summary of supported model inspections and include a target-renderer warning in inspection, import and export validation.

#### Scenario: Import a mixed GLB

- **WHEN** one valid file contains a mix of OPAQUE, MASK and BLEND parts
- **THEN** inspection does not mutate the document and one successful import increments its revision only once
- **AND** an incompatible profile produces an import error without a partial edit
