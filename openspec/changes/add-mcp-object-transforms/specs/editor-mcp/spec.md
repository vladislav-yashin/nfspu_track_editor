## ADDED Requirements

### Requirement: Transform supported scene placements through MCP

`scale_object`, `duplicate_object` and `snap_object_to_ground` SHALL require `document_id`, `expected_revision` and `object_id`. One effective call SHALL update all live members of a split model together, refresh the viewport and return affected IDs, resulting transforms and revision in one undoable edit.

#### Scenario: Reject a conflicting or unsupported request

- **WHEN** the revision or document differs, an ID is absent, a world article is targeted or a group member cannot be serialized
- **THEN** the response identifies the conflict or unsupported target and leaves selection, revision, placements and history intact

#### Scenario: Scale on local axes

- **WHEN** a client sets `scale` to [2, 1, 0.5] on a capable rotated GEOM placement
- **THEN** the absolute local scale changes about its pivot, list and selection reads show the scale and a subsequent move preserves it through staging and reopening

#### Scenario: Preserve legacy scale

- **WHEN** a scale is nonpositive, nonfinite or anisotropic on a uniform-only record
- **THEN** the entire call fails without approximating the scale or modifying history

#### Scenario: Clone an imported group

- **WHEN** the client duplicates one member with an optional finite world XYZ offset defaulting to zero
- **THEN** all live parts get fresh IDs and a separate group with matching assets, orientation and scale at the offset positions, and undo then redo restores the same clone IDs without changing the original

#### Scenario: Ground a raised placement

- **WHEN** the client snaps a prop above multiple drivable patches within the numerical support contract
- **THEN** the highest drivable patch covering the target pivot in XZ and at or below its Y supplies the reported contact height and source, excluding the moving group's own scene triangles
- **AND** only Y changes until the lowest transformed vertex of the group reaches that height

#### Scenario: Avoid spurious movement

- **WHEN** no patch or drawable bounds exist, or the prop already rests at the target height
- **THEN** the first two cases return an error and the last reports unchanged, with no revision or history change in any case

#### Scenario: Reject an unsupported numerical contact

- **WHEN** the target pivot has nonfinite X or Z or either exceeds ±100,000 metres, a member pivot, contact, drawable lower bound or proposed placement has absolute Y greater than 256 metres, or finite `f32` placements within those ranges cannot preserve one rigid vertical group translation and an immediate repeated snap without lost offsets, member divergence or buried geometry
- **THEN** the response identifies the unsupported numerical configuration and leaves selection, revision, placements and history intact

#### Scenario: Stage and reopen transformed placements

- **WHEN** the user stages pending scale, clone or ground snap edits outside the source installation
- **THEN** reopening the staged resources preserves the effective transforms, scales, shared assets and materials, and staging leaves the original installation, document dirty state and history intact regardless of selection
- **AND** an in-place save attempted while those edits are pending SHALL fail without saving any resource
