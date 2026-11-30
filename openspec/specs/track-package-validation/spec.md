# track-package-validation Specification

## Purpose

Provides a deterministic preflight for a prepared circuit package so an author or agent can find and fix geometry, gameplay, naming, and records problems before anything is published.

## Requirements

### Requirement: Validate a prepared package before publication

The editor SHALL validate a prepared circuit package in its scratch location before publishing it. It SHALL collect all error and warning diagnostics instead of stopping at the first failure, and it SHALL publish the package only when no error diagnostic remains.

#### Scenario: Publish a valid package

- **WHEN** validation finds no error diagnostics
- **THEN** the editor publishes the prepared package
- **AND** the result reports the validation warnings and the published path

#### Scenario: Block an invalid package

- **WHEN** validation finds at least one error diagnostic
- **THEN** the editor publishes nothing
- **AND** the source installation and existing packages remain unchanged
- **AND** the prepared package and its diagnostics remain available for correction

### Requirement: Report structured diagnostics

Every validation finding SHALL include a severity, machine-readable code, message, and, when applicable, a game-space location, resource path, object or mesh name, record or edge ID, and suggested correction.

#### Scenario: Report a geometry finding

- **WHEN** a route sample fails a continuity check
- **THEN** the diagnostic includes the sample coordinate and the failing mesh or road article
- **AND** it includes the measured and expected values

#### Scenario: Report a record finding

- **WHEN** a catalogue or saved-record check fails
- **THEN** the diagnostic includes the record index, track ID, and file name
- **AND** it identifies the mismatch without rewriting the record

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

### Requirement: Validate racing lines

The validator SHALL report a missing line, an open line, a point-count mismatch, a non-finite point, a line leaving the road corridor, a barrier crossing, or an abrupt direction or height change.

#### Scenario: Detect a line outside the corridor

- **WHEN** a racing-line point lies outside the drivable road or beyond a barrier
- **THEN** the validator reports an error with the point index and coordinate

#### Scenario: Detect a missing direction file

- **WHEN** a required forward or backward line is absent
- **THEN** the validator reports an error naming the direction and expected resource path

### Requirement: Validate visual road coverage

When a circuit uses imported GLB road sections, the validator SHALL sample the route against the placed visual meshes and SHALL report missing visual coverage or a visual height offset beyond the tolerance. This check SHALL be static and SHALL NOT launch a game engine.

#### Scenario: Detect a visual gap

- **WHEN** a route sample has no visual mesh triangle within the expected vertical range
- **THEN** the validator reports an error with the coordinate and the nearest visual asset

#### Scenario: Detect a visual height offset

- **WHEN** the nearest visual triangle is farther from the route height than the tolerance
- **THEN** the validator reports an error with both heights and the asset name

### Requirement: Validate registration identity and locale

The validator SHALL report a duplicate track file ID, catalogue ID, display name, title ID, or selector ID, and SHALL report a missing locale entry in the primary or Enhanced locale table.

#### Scenario: Detect a duplicate display name

- **WHEN** the proposed display name matches an existing track name without regard to case
- **THEN** the validator reports an error with the conflicting track ID and name

#### Scenario: Detect a locale failure

- **WHEN** a required title or selector entry is absent from a locale table
- **THEN** the validator reports an error naming the locale file and string ID

### Requirement: Validate saved-record compatibility

The validator SHALL compare the target `nfs5.trk` records with the installation catalogue and SHALL report a record-count, ID, order, or format mismatch without modifying the file. It SHALL identify whether the profile is compatible for appending the new circuit.

#### Scenario: Report an old-profile mismatch

- **WHEN** the saved records differ in count, IDs, or order from the catalogue
- **THEN** the validator reports an error with the first differing record index and both IDs
- **AND** the saved records remain byte-for-byte unchanged

#### Scenario: Report a compatible profile

- **WHEN** the saved records match the catalogue and preserve their existing bytes
- **THEN** the validator reports that the new record can be appended safely

### Requirement: Validate resource limits

The validator SHALL report a CRP article, material, primitive, FSH dimension or budget, EDG record, SCN parse, or texture-budget limit that the supported engines cannot load.

#### Scenario: Report a resource limit

- **WHEN** a prepared resource exceeds a supported limit
- **THEN** the validator reports an error naming the resource, the measured value, and the limit
- **AND** no incomplete package is published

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
