## ADDED Requirements

### Requirement: Bind primitive streams to the material's render method

Newly written CRP primitives SHALL reference vertex-stream slots by the semantics of their material's render method, resolved from the track's own render-method records and the bindings its native primitives already use. Export SHALL NOT assume a fixed method's slot layout.

#### Scenario: Export an Opaque article

- **WHEN** an imported or generated article binds a material whose render method is `Opaque`
- **THEN** the staged primitive descriptors name the slots of the `Opaque` key table and the package round-trips byte-identically to the previous exporter

#### Scenario: Export a cutout article with a different method

- **WHEN** an `alphaMode=MASK` material resolves to a cutout template whose render method is `FullAmbient`
- **THEN** the staged primitives name that method's UV and VT slots and carry no descriptor for a kind the method does not bind
- **AND** the exported package keeps the cutout method and the texture alpha

### Requirement: Reject incompatible material and stream bindings

Export SHALL fail with a diagnostic naming the material, method and stream kind when a primitive needs a kind its material's render method cannot bind and the material's built options consume that kind. A kind the method cannot bind SHALL be omitted only when unused. Staged descriptors out of range for the material's key table SHALL fail the export. Alpha-mask materials SHALL keep their cutout render method.

#### Scenario: Reject an incompatible material and stream pair

- **WHEN** a primitive needs a stream kind its material's render method cannot bind and the material's built options consume that kind
- **THEN** the export fails with the diagnostic and no broken package is written

#### Scenario: Reject mismatched staged descriptors

- **WHEN** a staged primitive's descriptor is out of range for its material's key table or names a slot the method does not bind for that kind
- **THEN** the export fails instead of producing the package
