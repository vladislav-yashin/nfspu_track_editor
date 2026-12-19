## ADDED Requirements

### Requirement: Prepare large textured local models as one bounded operation

The editor SHALL accept a supported local GLB across multiple decoded image windows without resampling or changing source order for textured or masked geometry. It SHALL preserve shared image identity and reject per-file and cumulative imported image budget overruns before committing any edit.

#### Scenario: An image spans asset groups

- **WHEN** a textured local model requires more than one asset and more than one decoded image window
- **THEN** the complete placement uses one pivot, one FSH entry per embedded image and the source resolution and alpha policy
- **AND** one Undo and one Redo remove and restore the whole import without reading the GLB again

#### Scenario: Failure late in preparation

- **WHEN** the last image cannot decode, the active import budget is exceeded or the placement cannot be validated
- **THEN** no assets, placements or textures are added and the document revision and history are unchanged
