# playable-circuit-creation Specification

## Purpose

Enable authors to create, edit, and stage playable closed circuits with road geometry, collision, and opponent routing.

## Requirements

### Requirement: Build a circuit package from a route

The editor SHALL accept a user-authored closed route in game-space metres and stage one set of track resources under a unique track ID that is playable in the original PC v3.5 game with NFS5 Enhanced and in OpenUnleashed. Both UI and MCP SHALL use the same generator and compatibility checks.

#### Scenario: Generate a playable circuit

- **WHEN** the user submits a valid circuit route, an installed source and a separate staging directory
- **THEN** the editor creates a package with visible road geometry, drivable collision, barriers, start data, and opponent routing
- **AND** the circuit opens in the editor and can be selected and raced in both engines after applying the staged registration data for each installation

#### Scenario: Reject invalid generation without publishing

- **WHEN** the input is invalid, the ID conflicts with an installed circuit, or a required resource fails validation
- **THEN** the editor reports a diagnostic and leaves the installation and existing packages unchanged

#### Scenario: Match a banked model using measured edges

- **WHEN** the route defines corresponding left and right road edges in race order
- **THEN** the editor derives the racing line from their midpoint and preserves the road width and banking in the collision mesh
- **AND** the barriers follow the supplied edges

### Requirement: Preserve gameplay data when staging edits

The editor SHALL preserve the generated circuit's gameplay resources and compatibility with both engines when staging its scene edits.

#### Scenario: Stage an edited circuit

- **WHEN** a generated circuit with scene edits is staged
- **THEN** the staged package includes the edited scene resources, road collision and opponent routing

#### Scenario: Stage a circuit with an imported visual road

- **WHEN** a route requests an imported road and the user stages it with a placed GLB asset
- **THEN** both engines render the imported scene with its bound textures and keep the generated road for collision and routing
- **AND** the editor omits the generated road from the viewport for the staged circuit

#### Scenario: The imported visual road is missing

- **WHEN** a route requests an imported road and the user stages it without any placed GLB assets
- **THEN** the editor reports the missing visual model and leaves existing packages unchanged

### Requirement: Prepare circuit registration for each installation

The editor SHALL stage target-specific registration from the selected installation data while preserving existing track records and localized strings. MCP SHALL accept explicit registration targets. The desktop editor SHALL provide the standard **Stage track…** action without a dedicated menu action for selecting additional registration targets.

#### Scenario: Stage an open circuit from the toolbar

- **WHEN** a generated circuit is active
- **THEN** the Track menu offers **Create circuit from JSON…** and **Export track loader package…** and omits **Stage circuit for installations…**
- **AND** **Stage track…** asks for the staging folder and uses the circuit's existing registration data when available

#### Scenario: Select a registered circuit in either engine

- **WHEN** the staged registration is applied to its matching installation
- **THEN** the track list and selector heading display the circuit name and the selected entry starts the intended circuit
- **AND** existing tracks and saved records remain available

#### Scenario: Register a circuit with a locale override

- **WHEN** the selected installation uses a supported locale override for the active language
- **THEN** the staged registration includes the name entries used by the track list and selector heading in that override
- **AND** the override's existing translations are preserved

### Requirement: Validate dual-engine circuit exports

The editor SHALL identify the affected resource and report a compatibility error before publishing a circuit if a known engine constraint cannot be satisfied.

#### Scenario: Complete a race on a textured circuit

- **WHEN** the same staged textured circuit is raced in each supported engine with opponents
- **THEN** the road and barriers are visible around the full lap without missing sections or stretched triangles
- **AND** cars start on the road, barriers constrain the player, and an opponent completes a counted lap in each supported direction

#### Scenario: A resource exceeds a supported limit

- **WHEN** a resource cannot be converted to fit the shared geometry or texture limits
- **THEN** the editor reports the resource and the limit and leaves installations and existing staged packages intact

### Requirement: Generate gameplay data from route extensions

The circuit generator SHALL accept optional route fields for drivable surface assignments, explicit start position and direction, racing lines, and barrier configuration. When those fields are absent, the generator SHALL keep the current default surface, start at the first route point, forward direction, derived racing line, and continuous edge barriers.

#### Scenario: Generate a circuit with surface assignments

- **WHEN** a route assigns supported surface types to sections
- **THEN** the generated road collision uses those types for the sections
- **AND** each section remains drivable and bounded by the generated barriers

#### Scenario: Generate a circuit with an explicit start

- **WHEN** a route sets a start position and direction
- **THEN** the generated start scene and racing lines use that start and direction
- **AND** the package can be raced in the selected direction

#### Scenario: Generate a circuit with custom racing lines

- **WHEN** a route supplies valid forward and backward racing lines
- **THEN** the generated `.lsp` resources contain the supplied lines
- **AND** the generated road and barriers remain unchanged by the line data

#### Scenario: Use the existing defaults

- **WHEN** a route omits the gameplay extensions
- **THEN** the generated package matches the existing default circuit behavior
- **AND** existing route JSON remains valid

### Requirement: Gate circuit publication on package validation

The circuit generator and staging operation SHALL run package validation on the prepared scratch package before publishing it. A package with an error diagnostic SHALL remain unpublished, and the result SHALL identify the diagnostics and the scratch location for correction.

#### Scenario: Publish after successful validation

- **WHEN** the prepared package passes validation
- **THEN** the generator or staging operation publishes the package as before
- **AND** the result includes the validation summary

#### Scenario: Keep a failed package unpublished

- **WHEN** the prepared package has an error diagnostic
- **THEN** the generator or staging operation publishes nothing
- **AND** the source installation and previously published packages remain unchanged
- **AND** the result identifies the failing validation codes and locations

#### Scenario: Preserve the existing success behavior

- **WHEN** a valid package passes validation
- **THEN** the existing track resources and registration outputs are unchanged by the validation step

### Requirement: Preserve circuit texture resolution during staging

Staging a generated circuit SHALL serialize the same FSH entries, dimensions, and pixels as in-place saving for the same document state. It SHALL NOT resample or reduce texture dimensions as part of staging.

#### Scenario: Stage and save agree on a large texture

- **WHEN** the active document contains a 1024×1024 texture and the user stages the generated circuit and saves the same state in place
- **THEN** both FSH files contain that entry at 1024×1024 with the same pixels
- **AND** staging changes no texture dimensions relative to the active document

#### Scenario: Keep an originally small texture unchanged

- **WHEN** a generated circuit uses a 128×128 texture and no replacement is pending
- **THEN** the staged FSH keeps the original entry at 128×128 and preserves its mip chain

#### Scenario: Textures exceed the budget

- **WHEN** the retained textures exceed the decoded-texture budget or an FSH block-size limit
- **THEN** staging reports the resource and the limit and publishes nothing

### Requirement: Warn about large textures without blocking publication

When a staged circuit retains a texture above 256 pixels on either side, the editor SHALL report a warning that the original PC v3.5 renderer may reject it. The warning SHALL NOT prevent publication.

#### Scenario: Publish a full-resolution circuit

- **WHEN** staging retains a 1024×1024 texture and all hard resource limits pass
- **THEN** validation reports the large-texture warning and the package remains publishable
- **AND** the staged FSH keeps the 1024×1024 entry

### Requirement: Create and install a desktop circuit through Track Loader

The desktop editor SHALL create a schema 1 package under `CustomTracks/<track-id>/` in the selected game folder without asking for a staging folder. It SHALL require `nfs5_enhanced.asi` next to `Porsche.exe` and provide an actionable diagnostic when the plugin is missing. It SHALL install the supplied `nfs5_track_loader.asi` next to the executable if absent and preserve an existing loader. Stock resources, registration tables, and saves SHALL remain untouched.

#### Scenario: Create a circuit on an Enhanced installation

- **WHEN** an author submits a valid new route on an Enhanced installation
- **THEN** the editor publishes the validated package to `CustomTracks/<track-id>/`, updates the track list, and opens it subject to the existing unsaved-changes confirmation
- **AND** the loader ASI is present next to the executable

#### Scenario: NFS5 Enhanced is missing

- **WHEN** the selected game folder lacks `nfs5_enhanced.asi`
- **THEN** the editor identifies the missing file and where to install it before retrying, and links to the official releases
- **AND** it publishes no package or loader

#### Scenario: Keep an existing Track Loader

- **WHEN** the game folder already contains `nfs5_track_loader.asi`
- **THEN** desktop creation uses that file without overwriting it
- **AND** the installed manifest uses explicit circuit metadata when the loader supports it, or the loader's default race type otherwise

#### Scenario: The track ID is already in use

- **WHEN** the new route matches an installed ID or its destination folder already exists
- **THEN** the editor reports the conflict and preserves existing resources

#### Scenario: Embed the current loader

- **WHEN** a build has no explicit loader override and the sibling distribution provides `dist/nfs5_track_loader.asi`
- **THEN** the editor SHALL embed those bytes and install them without requiring a sidecar
- **AND** automatic discovery SHALL use only the current filename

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

### Requirement: Stage a regenerated circuit under its existing identity

The editor SHALL stage an updated generated circuit using its current route marker, road, simulation slices, map, barriers, starts and both racing lines. It SHALL retain compatible authored content and run existing package validation before publication.

#### Scenario: Reopen a regenerated package

- **WHEN** an updated circuit with scene edits is staged successfully and reopened
- **THEN** the route, collision and directional gameplay agree with the committed revision, scene edits and registration identity survive, and the original package remains intact

#### Scenario: Withhold invalid output

- **WHEN** a regenerated package fails coverage or gameplay validation
- **THEN** the editor reports the failing location and publishes no replacement package
