## ADDED Requirements

### Requirement: Export a generated circuit with collision shoulders

The Enhanced MCP exporter SHALL accept an optional local collision sidecar for a generated circuit. It SHALL preserve the route, visual geometry and racing lines, emit non-rendered HAT-based shoulder patches and orient EDG contacts into the drivable corridor. It SHALL exclude trigger volumes, preserve real wall openings and keep the existing behavior when no sidecar is supplied.

#### Scenario: An actual barrier beyond the verge

- **GIVEN** a matching circuit and a kerb and grass strip backed by a physical barrier
- **WHEN** a caller exports with the sidecar
- **THEN** the shoulder is drivable up to the barrier
- **AND** a probe beyond the barrier has no suppressing patch at that elevation
- **AND** the world-space wall uses the same boundary as the shoulder

#### Scenario: A trigger crosses the route

- **GIVEN** a source barrier list containing corner, timing or pit triggers
- **WHEN** the shoulder is generated
- **THEN** those triggers generate no physical walls

#### Scenario: Incompatible source

- **WHEN** a caller selects malformed, oversized or non-overlapping collision data
- **THEN** the exporter reports the problem and publishes no ZIP
- **AND** the active editor state and the source files remain unchanged
