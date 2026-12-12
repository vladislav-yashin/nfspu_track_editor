## ADDED Requirements

### Requirement: Ship the optional sky group

The editor SHALL copy the staged `GameData/Track/Sky/<track-id>.fsh`, `.bin` and `.txt` files into the package directory as `<track-id>_sky.fsh`, `<track-id>_sky.bin` and `<track-id>_sky.txt`, declare them in the manifest as `sky_textures`, `sky_geometry` and `sky_config`, and SHALL ship and declare none of them when the staged circuit has no sky.

#### Scenario: Declare a complete sky group

- **WHEN** the staged circuit holds all three sky files
- **THEN** the manifest declares `resources.sky_textures` as `<track-id>_sky.fsh`, `resources.sky_geometry` as `<track-id>_sky.bin` and `resources.sky_config` as `<track-id>_sky.txt`
- **AND** the archive carries those three files beside the other resources, with the staged bytes
- **AND** the values pass the same plain-file-name and length rules as the other resources

#### Scenario: Ship no sky when none was staged

- **WHEN** the staged circuit holds no sky files
- **THEN** the manifest declares none of the three sky resources
- **AND** the archive contains no `_sky` file

#### Scenario: Refuse a partial sky group

- **WHEN** the staged circuit holds only some of the three sky files
- **THEN** the distributable validation reports a `sky_incomplete` error naming the missing file
- **AND** the export writes no ZIP
- **AND** the package is never reported as exported successfully
