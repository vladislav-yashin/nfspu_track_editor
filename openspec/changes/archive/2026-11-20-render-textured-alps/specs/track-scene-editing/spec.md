# Spec Delta

## MODIFIED Requirements

### Requirement: Open Alps from a local installation

The editor SHALL open Alps from a user-selected PC game installation and display the track geometry with its installed surface textures and scene cameras in a navigable 3D view. The editor SHALL use shaded geometry for materials without a usable texture and report unresolved references to expected textures.

#### Scenario: Load the installed track

- **WHEN** the user selects an installation with the required Alps resources and opens the track
- **THEN** the editor displays the track with the installed textures mapped to their corresponding road, terrain, and placed scenery surfaces by default
- **AND** the user can navigate the view, select a camera marker, and inspect its position

#### Scenario: Display a textured cutout

- **WHEN** an installed Alps material uses a texture with a cutout
- **THEN** the cutout shows the geometry behind it

#### Scenario: A material has no usable texture

- **WHEN** a track material has no texture or its texture reference cannot be resolved within the loaded resources
- **THEN** the viewport shades that surface and continues to show other textured surfaces and camera markers
- **AND** the editor identifies unresolved texture references with a diagnostic

#### Scenario: Required resource cannot be read

- **WHEN** a required resource is missing or malformed
- **THEN** the editor identifies the resource and reason and preserves any active document
