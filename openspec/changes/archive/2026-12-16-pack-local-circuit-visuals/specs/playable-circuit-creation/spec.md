## ADDED Requirements

### Requirement: Stage spatially local circuit visuals without changing draw semantics

The editor SHALL build bounded static visibility groups from referenced transformed geometry when staging imported circuit visuals. It SHALL preserve material and shading assignments, triangle order and winding, independent corner attributes, gameplay and source data.

#### Scenario: Stage distant sections from one placement

- **WHEN** a model includes separate clusters of nearby faces far apart in game space
- **THEN** the emitted draw windows and visibility bounds isolate local groups rather than reusing the whole model's bounds
- **AND** each group has a conservative enclosing box, centre and radius

#### Scenario: Retain doubled faces and seams

- **WHEN** positions repeat with different UVs or colors, including adjacent opposite-winding faces
- **THEN** each original corner retains its attributes and the faces retain their order
- **AND** identical baked position records are shared within a draw without exceeding index limits

#### Scenario: Keep sparse and alpha geometry safe

- **WHEN** a scene interleaves sparse or blended surfaces and compact detail
- **THEN** grouping preserves all oriented triangles and their submission order within bounded windows
- **AND** the gameplay resources and source installation remain unchanged
