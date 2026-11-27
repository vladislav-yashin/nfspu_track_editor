# Spec Delta

## MODIFIED Requirements

### Requirement: Preview a static model import

The editor SHALL accept a self-contained glTF 2.0 binary file by local path or provided bytes for inspection and display its geometry, scene bounds, dimensions, pivot, vertex and triangle counts, materials, alpha modes, and conversion diagnostics before import. A supported model SHALL consist of static triangle geometry from one scene with at most one UV set used for base color.

#### Scenario: Inspect a supported model

- **WHEN** a user selects a supported GLB by local path or provided bytes
- **THEN** the preview shows the model with its proposed material bindings, scene bounds, triangle and vertex counts, dimensions, and pivot in game coordinates
- **AND** the preview states the coordinate conversion and that node transforms are baked
- **AND** inspection leaves the document and history intact

#### Scenario: An input does not fit the supported profile

- **WHEN** an input is malformed, requires an external resource, exceeds an import or memory limit, or uses an unsupported required feature
- **THEN** inspection reports a diagnostic and prevents import
- **AND** supported files with omitted optional material channels receive a diagnostic that identifies the channels

### Requirement: Bind base-color textures for imported models

The editor SHALL support base-color and embedded static PNG or JPEG base-color images for opaque and alpha-mask materials. It SHALL allocate one FSH name for each new image used by an import operation and generate mip levels. It SHALL allow a user to bind a compatible existing track texture explicitly.

#### Scenario: Import an embedded image

- **WHEN** a material uses a supported embedded base-color image
- **THEN** the asset references a new FSH entry with a free four-character name and valid mip levels
- **AND** existing FSH entries and their material references are preserved
- **AND** image alpha is preserved for an alpha-mask material

#### Scenario: Reuse a track texture

- **WHEN** the user chooses an existing compatible track texture for a material
- **THEN** the new material references that entry and the import preserves its image data

#### Scenario: Reuse an image across split groups

- **WHEN** an automatically split model uses the same embedded image in more than one group
- **THEN** every group references the same FSH entry
- **AND** the import allocates no duplicate texture entry for that image

### Requirement: Import and place a reusable static asset

The editor SHALL import one or more reusable library assets for a supported model and create their decorative placements in the active forward scene as one undoable edit. The assets SHALL be available for subsequent placement through the existing library controls.

#### Scenario: Import and place a model

- **WHEN** the active forward scene is editable and the inspected model and placement are valid
- **THEN** the new placement or placements are selected and visible in the viewport and object list
- **AND** the asset or assets appear in the library and imported textures appear in the object inspector

#### Scenario: Undo and redo the import

- **WHEN** the import is undone and then redone
- **THEN** Undo removes every asset, new texture entry, and placement created by that import from the active state
- **AND** Redo restores the same asset tags, texture names, and placement IDs with the original input file unavailable

## ADDED Requirements

### Requirement: Partition a large model for import

The editor SHALL partition a model that exceeds a per-asset import budget into the fewest groups that each satisfy the vertex, triangle-corner, part, material, and texture budgets, while preserving material assignments, UV coordinates, and the model's world placement.

#### Scenario: Plan a split import

- **WHEN** a user inspects a model that exceeds one or more per-asset budgets
- **THEN** the preview reports each proposed group with its bounds, vertex count, triangle count, materials, and texture usage
- **AND** the preview reports why the model cannot be imported as one asset

#### Scenario: Import every group together

- **WHEN** the user imports a split model
- **THEN** the editor creates every group in one edit with the same source-to-game transform
- **AND** the placed groups reproduce the inspected model without a gap, duplicate offset, or independent pivot
- **AND** one Undo step removes all groups

#### Scenario: Keep split groups aligned

- **WHEN** the user moves or rotates one placement from a split import
- **THEN** the editor identifies the placement as part of a model group
- **AND** the group transform changes without changing the relative offsets of its parts

### Requirement: Preserve alpha-mask visuals

The editor SHALL support alpha-mask (cutout) materials for imported visuals by preserving image alpha and selecting a compatible cutout material. It SHALL reject alpha-blend materials with a diagnostic instead of converting them to opaque.

#### Scenario: Import a cutout material

- **WHEN** a supported material uses alpha-mask mode and a compatible track cutout material exists
- **THEN** the imported asset preserves the texture alpha and renders with cutout behavior
- **AND** staged geometry and textures continue to show the cutout after reopening

#### Scenario: Reject an unsupported blend material

- **WHEN** a material uses alpha-blend mode
- **THEN** inspection reports that blend materials are unsupported in this change
- **AND** the import is rejected without changing the document

### Requirement: Keep imported visuals separate from physical road data

An imported GLB SHALL remain decorative visual data. It SHALL NOT create or replace drivable collision surfaces, barriers, start data, or racing lines.

#### Scenario: Import a visual road model

- **WHEN** a user imports GLB sections for a generated circuit
- **THEN** the imported geometry is placed as visual assets
- **AND** the circuit's generated road, collision, barriers, start data, and racing lines remain unchanged
