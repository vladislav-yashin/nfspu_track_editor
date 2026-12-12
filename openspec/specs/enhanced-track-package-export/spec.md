# enhanced-track-package-export Specification

## Purpose

Exports a generated circuit as an installable NFS5 Enhanced ZIP package so an author can distribute it without shipping stock game data or the external loader.

## Requirements

### Requirement: Export an installable archive

The editor SHALL export a ZIP whose root mirrors the game root and contains `CustomTracks/<track-id>/manifest.json`, the circuit's required resources and `CustomTracks/<track-id>/README.txt`. The manifest SHALL use package contract schema 1 and package-relative file names. The archive SHALL be extractable into an NFS5 Enhanced game root without overwriting built-in game data.

#### Scenario: Export a validated circuit

- **WHEN** the active document is a generated circuit whose staged resources pass validation
- **THEN** the editor writes a ZIP containing `CustomTracks/<track-id>/manifest.json` and the geometry, textures, edges, environment, map, forward start and backward start resources
- **AND** the archive root contains only `CustomTracks/`, and the README is `CustomTracks/<track-id>/README.txt`
- **AND** extracting the archive creates no file at the game root, so a stock case-insensitive `readme.txt` cannot be overwritten
- **AND** no stock `GameData`, `FEData` or save file is written

#### Scenario: Keep the loader outside the archive

- **WHEN** the editor writes the archive
- **THEN** the archive does not contain an ASI file
- **AND** the README states that NFS5 Enhanced and `nfs5_custom_tracks.asi` are required, names the supported manifest schema, and gives the extraction steps
- **AND** the result identifies the loader file as an external requirement

### Requirement: Author package metadata

The editor SHALL let the author set the manifest display name, version and author through the desktop UI and through MCP. The display name SHALL be 1-19 printable ASCII characters without leading or trailing whitespace. The version SHALL be optional and at most 32 printable ASCII characters. The author SHALL be optional and at most 64 printable ASCII characters. The UI SHALL prefill the name from the stable track ID and a default version.

#### Scenario: Export with custom metadata

- **WHEN** the author supplies a display name and optional version and author
- **THEN** the manifest contains those values under the schema 1 field names
- **AND** empty optional values are omitted from the manifest

#### Scenario: Reject invalid metadata

- **WHEN** the display name is empty, too long, or has surrounding whitespace, or the version or author exceeds its limit or contains an unprintable character
- **THEN** the editor reports the failing field and limit
- **AND** the editor writes no archive

### Requirement: Author the exported track type

The Enhanced export SHALL let authors choose Circuit or Sprint in the desktop dialog and through MCP. The ZIP manifest SHALL retain schema 1 and serialize an explicit selection as the top-level `track_type` string `circuit` or `sprint`. The desktop dialog SHALL preselect Circuit for generated circuits.

#### Scenario: Export a circuit from the desktop

- **WHEN** an author exports from the desktop with Circuit selected
- **THEN** the ZIP manifest contains `track_type` set to `circuit`
- **AND** the installation instructions identify the required loader support for this field

#### Scenario: Export a sprint through either entry point

- **WHEN** the author selects Sprint in the dialog or supplies `sprint` through MCP
- **THEN** the ZIP manifest contains `track_type` set to `sprint`

#### Scenario: Preserve an existing MCP caller

- **WHEN** an MCP export request omits the track type
- **THEN** the export omits the `track_type` key and retains its prior manifest behavior

#### Scenario: Reject an unsupported MCP value

- **WHEN** an MCP request supplies an unsupported track type
- **THEN** the editor reports the invalid input and writes no ZIP

### Requirement: Author the exported acceleration preference

The Enhanced export SHALL offer a checked-by-default Accelerated rendering checkbox in the desktop dialog. The schema 1 ZIP manifest SHALL serialize an explicit selection as the top-level Boolean `accelerate_rendering`. MCP SHALL accept the same optional Boolean. The installation instructions SHALL identify the required loader support when the field is present.

#### Scenario: Export from the desktop with the default selection

- **WHEN** an author opens the Enhanced export dialog and exports with its initial acceleration selection
- **THEN** the checkbox is checked and the ZIP manifest contains `"accelerate_rendering": true`

#### Scenario: Export with acceleration disabled

- **WHEN** the author clears the checkbox or supplies `false` through MCP
- **THEN** the ZIP manifest contains `"accelerate_rendering": false`

#### Scenario: Preserve an existing MCP caller

- **WHEN** an MCP export request omits the acceleration setting
- **THEN** the ZIP manifest omits the setting and the loader can apply its enabled default

#### Scenario: Reject an invalid MCP value

- **WHEN** an MCP request supplies a non-Boolean acceleration setting
- **THEN** the editor reports invalid input and writes no ZIP

### Requirement: Validate before distribution

The editor SHALL validate a fresh staging snapshot against the files the archive ships: the manifest schema, identity, metadata limits, package-relative references, and the geometry, textures, edges and start scenes. It SHALL withhold the ZIP while such an error remains; warnings SHALL NOT block it. Route-relative staging findings SHALL NOT block distribution because the archive carries no route metadata or racing lines.

#### Scenario: Export with missing resources

- **WHEN** a required resource, such as the collision edges or a start scene, is absent from the staged package
- **THEN** the editor reports the missing resource
- **AND** the editor writes no ZIP
- **AND** the staged package and its diagnostics remain available for correction

#### Scenario: Export a package with route-relative findings

- **WHEN** the document's route metadata disagrees with the packaged geometry, so the staging preflight reports route, barrier or grid findings
- **THEN** the editor still writes the archive when the shipped resources and identity pass
- **AND** the result reports the resource validation summary

#### Scenario: Export with a warning

- **WHEN** resource validation reports only warnings
- **THEN** the editor writes the archive
- **AND** the result includes the validation summary

#### Scenario: Report a failed export with codes

- **WHEN** the export gate rejects the package
- **THEN** the message names the error codes with their counts
- **AND** it points to `validation/report.json` in the kept package

### Requirement: Warn about a catalogue identity

The editor SHALL compare the track ID with the source installation catalogue and SHALL report a warning when the catalogue already contains that ID. The warning SHALL NOT block the archive. The package's own appended registration row SHALL NOT produce the warning.

#### Scenario: Catalogue already contains the ID

- **WHEN** the source catalogue contains a record with the circuit ID that the package cannot prove is its own registration
- **THEN** the editor reports a warning that the loader rejects the package if a built-in circuit uses this identity
- **AND** the archive is still written when the shipped resources pass

#### Scenario: Export a normally registered package

- **WHEN** the source catalogue contains the circuit's own appended registration row and no other row uses the ID
- **THEN** the editor reports no identity finding
- **AND** the export may proceed

### Requirement: Preserve identity across exports

The editor SHALL take the package ID from the generated circuit, not from the display name, and SHALL keep the same `CustomTracks/<track-id>/` path for every export of that circuit unless the author changes the circuit identity.

#### Scenario: Rename and re-export

- **WHEN** the author changes only the circuit's display name and exports again
- **THEN** the manifest keeps the original ID and package path
- **AND** only the manifest `name` and the ZIP file name change

### Requirement: Export a single high-resolution track texture archive

Enhanced package export SHALL support a valid high-resolution circuit FSH above the legacy 64 MiB decoded texture budget when it is within the compatible loader's documented limits. Desktop and MCP exports SHALL preserve the staged FSH bytes in the package's single declared schema 1 track texture resource. The ZIP step SHALL use bounded additional memory with respect to the staged FSH size.

#### Scenario: Export a supported large FSH

- **WHEN** an author exports an accelerated Enhanced package with a supported FSH larger than the native texture budget
- **THEN** the ZIP contains one declared track texture FSH with the same bytes as staging
- **AND** the installation instructions identify the loader support required for large FSH files

#### Scenario: Export with acceleration disabled

- **WHEN** the author disables acceleration and exports an otherwise valid large FSH
- **THEN** the ZIP preserves the same texture archive and the disabled acceleration preference
- **AND** the instructions state that native texture compatibility is the author's responsibility

#### Scenario: Reject an unsupported input

- **WHEN** the FSH is malformed or exceeds a documented Enhanced export limit
- **THEN** export reports the failing condition and publishes no ZIP

### Requirement: Re-export an installed Track Loader package

The editor SHALL make Track Loader package export available for a loaded schema 1 package from `CustomTracks` without requiring editor route metadata. The archive SHALL preserve the manifest's track ID, resource names and optional resource declarations, and include current document edits to declared resources.

#### Scenario: Export a package with custom resource names

- **WHEN** an author exports an installed track without a circuit route file
- **THEN** the ZIP contains the resources declared by the source manifest under `CustomTracks/<track-id>/` using their declared filenames
- **AND** unchanged resources retain their bytes, and absent optional resources remain absent
- **AND** the source installation is unchanged

#### Scenario: Preserve legacy desktop metadata

- **WHEN** the installed manifest omits the track type or acceleration preference and the author accepts the export dialog defaults
- **THEN** the corresponding field remains absent in the exported manifest

#### Scenario: Export pending edits

- **WHEN** an author edits an installed track and exports it without saving
- **THEN** the archive contains the edited resources under their declared filenames
- **AND** the unchanged installed resources remain the source of the other archive entries

#### Scenario: A declared resource is unavailable

- **WHEN** a declared file is missing at export time or the installed manifest changes the resource mapping after opening
- **THEN** the editor reports the affected file or asks the author to reopen the package
- **AND** the export publishes no ZIP
