# Spec Delta

## MODIFIED Requirements

### Requirement: Replace a shared track texture from the object inspector

The object inspector SHALL list the track FSH textures used by the selected object's rendered surfaces and accept a PNG at the original dimensions or larger with the same aspect ratio for any listed entry. A replacement SHALL update every surface using the same entry and produce one edit in the shared document history.

#### Scenario: Replace a texture shared by scene objects

- **WHEN** the user selects a drawable CRP article or SCN placement and imports a valid PNG for one of its listed textures
- **THEN** the viewport shows the replacement on every surface using that FSH entry, including surfaces of other objects
- **AND** other texture entries, UV mapping, material addressing, and material render settings are preserved
- **AND** the inspector identifies the replaced entry and explains that the replacement affects every surface using it

#### Scenario: Undo or redo a replacement

- **WHEN** the user undoes or redoes a replacement from the inspector or MCP
- **THEN** every affected surface shows the previous or next image, respectively, and the inspector reflects the resulting state
- **AND** subsequent previews and exports work when the original PNG file is moved or removed

#### Scenario: Reject an invalid replacement

- **WHEN** a user cancels the picker or supplies unreadable, oversized, malformed, animated, smaller, or differently proportioned PNG input
- **THEN** the active image, document revision, and edit history are preserved
- **AND** an invalid input produces a diagnostic

#### Scenario: Handle an object without a replaceable texture

- **WHEN** a selected object has no resolved, unambiguous texture in the active track's FSH
- **THEN** the inspector indicates that no track texture on that object can be replaced

#### Scenario: Import a higher-resolution texture

- **WHEN** the user imports a supported PNG that is larger than the original at the same aspect ratio
- **THEN** the inspector and its preview show the replacement at its imported dimensions
- **AND** Undo and Redo restore the corresponding image and dimensions
- **AND** saving or exporting the FSH and reopening it preserves the replacement dimensions and regenerated mipmaps
