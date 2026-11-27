# Spec Delta

## ADDED Requirements

### Requirement: Generate gameplay data from route extensions

The circuit generator SHALL accept optional route fields for drivable surface assignments, explicit start position and direction, racing lines, and barrier configuration. When those fields are absent, the generator SHALL keep the current default surface, start at the first route point, forward direction, derived racing line, and continuous edge barriers.

#### Scenario: Generate a circuit with surface assignments

- **WHEN** a route assigns supported surface types to sections
- **THEN** the generated road collision uses those types for the sections
- **AND** each section remains drivable and bounded by the generated barriers

#### Scenario: Generate a circuit with an explicit start

- **WHEN** a route sets a start position and direction
- **THEN** the generated start scene and racing lines use that start and direction
- **AND** the package can be raced in the selected direction

#### Scenario: Generate a circuit with custom racing lines

- **WHEN** a route supplies valid forward and backward racing lines
- **THEN** the generated `.lsp` resources contain the supplied lines
- **AND** the generated road and barriers remain unchanged by the line data

#### Scenario: Use the existing defaults

- **WHEN** a route omits the gameplay extensions
- **THEN** the generated package matches the existing default circuit behavior
- **AND** existing route JSON remains valid
