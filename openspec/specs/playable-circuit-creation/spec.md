# playable-circuit-creation Specification

## Purpose

Enable authors to create, edit, and stage playable closed circuits with road geometry, collision, and opponent routing.

## Requirements

### Requirement: Build a circuit package from a route

The editor SHALL accept a user-authored closed route in game-space metres and create a staged circuit using a unique track ID. Both UI and MCP SHALL use the same generator.

#### Scenario: Generate a playable circuit

- **WHEN** the user submits a valid circuit route, an installed source and a separate staging directory
- **THEN** the editor creates a package with visible road geometry, drivable collision, barriers, start data, and opponent routing
- **AND** the generated circuit can be opened in the editor and launched by ID in OpenUnleashed

#### Scenario: Reject invalid generation without publishing

- **WHEN** the input is invalid, the ID conflicts with an installed circuit, or a required resource fails validation
- **THEN** the editor reports a diagnostic and leaves the installation and existing packages unchanged

#### Scenario: Match a banked model using measured edges

- **WHEN** the route defines corresponding left and right road edges in race order
- **THEN** the editor derives the racing line from their midpoint and preserves the road width and banking in the collision mesh
- **AND** the barriers follow the supplied edges

### Requirement: Preserve gameplay data when staging edits

The editor SHALL preserve the generated circuit's gameplay resources when staging its scene edits.

#### Scenario: Stage an edited circuit

- **WHEN** a generated circuit with scene edits is staged
- **THEN** the staged package includes the edited scene resources, road collision and opponent routing

#### Scenario: Stage a circuit with an imported visual road

- **WHEN** a route requests an imported road and the user stages it with a placed GLB asset
- **THEN** the staged circuit renders the imported scene and keeps the generated road for collision and routing
- **AND** the editor omits the generated road from the viewport for the staged circuit

#### Scenario: The imported visual road is missing

- **WHEN** a route requests an imported road and the user stages it without any placed GLB assets
- **THEN** the editor reports the missing visual model and leaves existing packages unchanged
