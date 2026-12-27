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
- **AND** the README states that NFS5 Enhanced and `nfs5_track_loader.asi` are required, names the supported manifest schema and the racing-line resources the package declares, and gives the extraction steps
- **AND** the result identifies the loader file as an external requirement
