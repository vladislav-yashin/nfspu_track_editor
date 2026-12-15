## ADDED Requirements

### Requirement: Resolve unused declared cutouts from verified stream semantics

The editor SHALL accept a declared cutout template without native draws only when the track's directly verified bindings unambiguously identify its required position and texture keys. The editor SHALL retain the cutout method and its alpha data and reject partial, contradictory or ambiguous evidence.

#### Scenario: Stage the first masked object on a generated circuit

- **WHEN** a track's verified road streams identify the required keys and the declared cutout method has those keys but no draws
- **THEN** the first masked object uses the cutout method's own slots and stages without an unbound diffuse stream

#### Scenario: Reject ambiguous or incomplete bindings

- **WHEN** a required key cannot be identified uniquely, or the target has contradictory native evidence
- **THEN** staging fails with a stream diagnostic instead of guessing slots
