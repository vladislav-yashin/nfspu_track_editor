## ADDED Requirements

### Requirement: Place verified native knockable props

The editor SHALL let authors preview, place and edit verified stock knockable props. MCP SHALL expose the same eligible assets and revision-guarded placement. Placement and subsequent transform or deletion SHALL use normal editor history.

#### Scenario: Stage a native traffic cone

- **GIVEN** a track and an eligible native traffic-cone asset
- **WHEN** an author places the cone and stages the track
- **THEN** the placement and required native behavior data are exported
- **AND** the placement is not added to accelerated static geometry or fixed road collision

#### Scenario: Undo native prop placement

- **WHEN** an author undoes a new prop placement
- **THEN** the new placement disappears from the effective document and export
- **AND** the original track assets and other placements remain unchanged
