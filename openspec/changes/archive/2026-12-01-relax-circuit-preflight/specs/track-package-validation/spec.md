## MODIFIED Requirements

### Requirement: Validate route and collision continuity

The validator SHALL sample the route more densely than the generator and SHALL report drivable-coverage gaps, height jumps, excessive grade changes, folded road sections, width violations, and missing barrier sections.

#### Scenario: Detect a coverage hole

- **WHEN** a sampled route point has no drivable patch or its patch height differs from the route height beyond the tolerance
- **THEN** the validator reports an error with the point coordinate and sample index

#### Scenario: Detect a height jump

- **WHEN** the route height changes faster than the supported grade between adjacent samples
- **THEN** the validator reports an error with both sample coordinates and the measured change

#### Scenario: Detect a barrier gap

- **WHEN** a route-derived wall file bounds most sections but one section has no wall in the corridor at any sampled point
- **THEN** the validator reports an error with the section index, side and endpoints

### Requirement: Validate the start grid

The validator SHALL compute the grid slots for the requested racer count and SHALL report any slot whose road surface is missing or farther from the road height under the slot than the vertical tolerance, and any slot that lies outside the barriers, overlaps another slot, or is inconsistent with the start scene.

#### Scenario: Detect an off-road grid slot

- **WHEN** a computed grid slot has no drivable patch at the road height under the slot
- **THEN** the validator reports an error with the grid position, slot index, and coordinate

#### Scenario: Detect a start-scene mismatch

- **WHEN** the start scene trigger does not resolve to the intended start slice for the selected direction
- **THEN** the validator reports an error with the trigger position and resolved slice

## ADDED Requirements

### Requirement: Accept walls placed on the runoff

The validator SHALL accept a barrier record that crosses the corridor outside the road edge when it crosses the outward ray for the whole section. The corridor SHALL extend at least 10 m beyond the edge and the record SHALL stay within a few metres of the road height.

#### Scenario: Accept a stock wall on the shoulder

- **WHEN** an EDG record runs parallel to the section several metres outside the road edge, within the corridor and near the road height
- **THEN** the validator does not report a missing barrier for that section

#### Scenario: Keep reporting a missing wall

- **WHEN** no EDG record crosses the section's outward ray within the corridor
- **THEN** the validator reports the section as unbounded

### Requirement: Treat a wall file that does not follow the route as advisory

When more than a quarter of the checked section sides have no wall in the corridor, the validator SHALL report one warning that the wall file does not follow the route instead of per-section errors. The package keeps its own walls, and the engine rebuilds its cache from the track mesh. An empty wall file SHALL remain an error.

#### Scenario: Package built from another geometry

- **WHEN** the wall file bounds most of some other geometry instead of the route
- **THEN** the validator reports one `barrier_coverage` warning and does not block publication

#### Scenario: Empty wall file

- **WHEN** the collision edge file has no usable records
- **THEN** the validator reports a `barrier_missing` error and blocks publication

### Requirement: Compare the start grid with the road under the slot

The start slot SHALL include the height the game adds when placing a car, and the validator SHALL compare the surface height with the road under the slot rather than with the lifted slot position.

#### Scenario: Start on a banked or graded road

- **WHEN** a grid slot sits on drivable road whose surface height differs from the section centre because of banking or grade
- **THEN** the validator does not report the slot as off-road

### Requirement: Validate registration only when the package ships it

A staging snapshot SHALL include the catalogue and locale files only when the package carries a registration manifest. Without a registration overlay, the staged package SHALL contain track resources only and registration checks SHALL be skipped.

#### Scenario: Stage a package without registration

- **WHEN** the opened package has no `registration/targets.json`
- **THEN** staging does not copy the catalogue on its own
- **AND** the preflight does not report a missing locale table

#### Scenario: Stage a package with registration

- **WHEN** the opened package declares registration files
- **THEN** the staged snapshot keeps the catalogue and locale checks
