## MODIFIED Requirements

### Requirement: Export an installable archive

The editor SHALL export a ZIP whose root mirrors the game root and contains `CustomTracks/<track-id>/manifest.json`, the circuit's required resources and `CustomTracks/<track-id>/README.txt`. The manifest SHALL use package contract schema 1 and package-relative file names. The archive SHALL be extractable into an NFS5 Enhanced game root without overwriting built-in game data.

#### Scenario: Export a validated circuit

- **WHEN** the active document is a generated circuit whose staged resources pass validation
- **THEN** the editor writes a ZIP containing `CustomTracks/<track-id>/manifest.json` and the geometry, textures, edges, environment, map, forward start, backward start, forward racing-line and backward racing-line resources
- **AND** the archive root contains only `CustomTracks/`, and the README is `CustomTracks/<track-id>/README.txt`
- **AND** extracting the archive creates no file at the game root, so a stock case-insensitive `readme.txt` cannot be overwritten
- **AND** no stock `GameData`, `FEData` or save file is written

#### Scenario: Keep the loader outside the archive

- **WHEN** the editor writes the archive
- **THEN** the archive does not contain an ASI file
- **AND** the README states that NFS5 Enhanced and `nfs5_custom_tracks.asi` are required, names the supported manifest schema and the racing-line resources the package declares, and gives the extraction steps
- **AND** the result identifies the loader file as an external requirement

### Requirement: Validate before distribution

The editor SHALL validate a fresh staging snapshot against the files the archive ships: the manifest schema, identity, metadata limits, package-relative references, the geometry, textures, edges, start scenes and both racing lines. It SHALL withhold the ZIP while such an error remains; warnings SHALL NOT block it. Route-relative staging findings SHALL NOT block distribution because the archive carries no route metadata.

#### Scenario: Export with missing resources

- **WHEN** a required resource, such as the collision edges, a start scene or a racing line, is absent from the staged package
- **THEN** the editor reports the missing resource
- **AND** the editor writes no ZIP
- **AND** the staged package and its diagnostics remain available for correction

#### Scenario: Report a package staged without racing lines as incomplete

- **WHEN** the staged package has no `GameData/Track/racer/work/<track-id>0.lsp` or `<track-id>1.lsp`, as a package prepared before the racing lines were part of the export
- **THEN** the distributable validation reports a `line_missing` error naming the missing direction and the staged path
- **AND** the export writes no ZIP and the message names the failing codes
- **AND** the package is never reported as exported successfully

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

## ADDED Requirements

### Requirement: Ship both racing lines

The editor SHALL copy the staged `GameData/Track/racer/work/<track-id>0.lsp` and `<track-id>1.lsp` files into the package directory as `<track-id>0.lsp` and `<track-id>1.lsp`, declare them in the manifest as `racing_line_forward` and `racing_line_backward`, and SHALL NOT regenerate their contents.

#### Scenario: Declare the racing lines in the manifest

- **WHEN** the editor writes the manifest
- **THEN** `resources.racing_line_forward` is `<track-id>0.lsp` and `resources.racing_line_backward` is `<track-id>1.lsp`
- **AND** both values pass the same plain-file-name, reserved-name, extension and length rules as the other resources
- **AND** the entries appear in the package directory beside the other resources, not under a `racer/work` directory

#### Scenario: Copy the staged lines instead of regenerating them

- **WHEN** the staged package holds both line files
- **THEN** the archive entries carry exactly the staged bytes for each direction
- **AND** the export does not compute line geometry from the route
