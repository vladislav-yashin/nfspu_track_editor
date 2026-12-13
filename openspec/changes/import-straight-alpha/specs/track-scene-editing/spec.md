## MODIFIED Requirements

### Requirement: Preserve alpha-mask visuals

The editor SHALL keep OPAQUE, MASK and BLEND as distinct imported modes. It SHALL preserve a mask's image alpha and select a compatible cutout profile. It SHALL preserve a blended image's continuous alpha and select an evidenced straight-alpha profile, or reject the operation without editing the document. The editor SHALL indicate that the target renderer may impose an alpha threshold, depth writes and its own ordering.

#### Scenario: Import a cutout material

- **WHEN** a supported material uses alpha-mask mode and a compatible track cutout material exists
- **THEN** the imported asset preserves the texture alpha and renders with cutout behavior
- **AND** staged geometry and textures continue to show the cutout after reopening

#### Scenario: Reject an unsupported blend material

- **WHEN** a material requests BLEND and the active track has no compatible straight-alpha state and unambiguous streams
- **THEN** the editor rejects the import without changing the document, rather than silently forcing a cutout or opaque surface

#### Scenario: Preview an imported blend

- **WHEN** rendering a material with BLEND
- **THEN** the preview composites its straight alpha after solid surfaces without writing translucent fragments into the depth buffer
- **AND** a double-sided pair does not double the opacity

#### Scenario: Stage a blend without native examples

- **WHEN** a straight-alpha template is declared but has not been used by native primitives
- **THEN** the editor requires unambiguous native stream evidence for its own keys and rejects incompatible blend state or unsupported bindings
- **AND** emitted materials preserve the appropriate texture and method, without manufacturing a diffuse slot

#### Scenario: Share image data safely

- **WHEN** the same source image is used by opaque and blended surfaces
- **THEN** a forced opaque alpha does not erase the blended alpha
- **AND** the additional retained pixels count towards the existing mip budgets
